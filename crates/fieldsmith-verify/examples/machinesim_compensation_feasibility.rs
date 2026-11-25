//! Machine-twin compensation feasibility proof (Q16, cheapest-first, NO hardware).
//!
//! Proves the deflection PRE-COMPENSATION math on the real exokey §4.2 clamp toolpath before any
//! sensor is fitted: predict deflection per point from the V80 machine compliance map (position-
//! dependent gantry sag) + a tool-cantilever model (cut force × tool compliance), offset the G-code
//! by the inverse prediction, and show the predicted residual drops from ~tens of µm (uncompensated)
//! to ~few µm (compensated). See docs/design/cnc-machine-twin.md §12 (compensation architecture).
//!
//! HONEST: this is a model-accuracy-limited SIMULATION, not machine-validated. The "true" plant and
//! the compensation model use deliberately different parameters (Kc, epoxy-granite modulus, tool
//! stiffness, rail contact) to represent calibration uncertainty — the residual emerges from that
//! mismatch, so the proof is not circular. The real residual floor also includes the Duet microstep
//! (~1.5 µm) + backlash (unmeasured), named below.
//!
//! Run: cargo run -p fieldsmith-verify --example machinesim_compensation_feasibility [out.gcode]
//! Pure analytical model + G-code parsing (no FEM solve); writes the pre-compensated G-code.

use std::collections::BTreeMap;

// ---- V80 machine model (reduced-order gantry compliance) ----
const E_STEEL: f64 = 200_000.0;
const E_AL: f64 = 69_000.0;
const Y_BEAM_L: f64 = 700.0;
const X_BRIDGE_L: f64 = 600.0;
const SCREW_ROOT_D: f64 = 13.5;

/// Composite Y-beam EI (N·mm²) for a given epoxy-granite modulus (transformed section).
fn y_beam_ei(e_eg: f64) -> f64 {
    let i_outer = 100.0 * 140.0_f64.powi(3) / 12.0;
    let i_inner = 94.0 * 134.0_f64.powi(3) / 12.0;
    E_STEEL * (i_outer - i_inner) + e_eg * i_inner
}
/// 4080 Al X-bridge EI (hollow-box approx, N·mm²).
fn x_bridge_ei() -> f64 {
    let i = (40.0 * 80.0_f64.powi(3) - 30.0 * 70.0_f64.powi(3)) / 12.0;
    E_AL * i
}
fn ss_compliance(a: f64, l: f64, ei: f64) -> f64 {
    let a = a.clamp(0.0, l);
    a * a * (l - a) * (l - a) / (3.0 * ei * l) // mm/N
}
/// Machine tool-point vertical compliance at (x,y) [µm/N], parameterized by the uncertain params.
fn machine_compliance_z(x: f64, y: f64, e_eg: f64, rail_k_n_um: f64, z_ram_k_n_um: f64) -> f64 {
    let c_xbridge = ss_compliance(x, X_BRIDGE_L, x_bridge_ei());
    let c_ybeam = 0.5 * ss_compliance(y, Y_BEAM_L, y_beam_ei(e_eg));
    let c_zram = 1.0 / (z_ram_k_n_um * 1000.0);
    let c_rails = 4.0 / (rail_k_n_um * 1000.0);
    let screw_a = std::f64::consts::PI * (SCREW_ROOT_D / 2.0).powi(2);
    let c_screw = 1.0 / (E_STEEL * screw_a / Y_BEAM_L);
    (c_xbridge + c_ybeam + c_zram + c_rails + c_screw) * 1e3 // mm/N → µm/N (×1000 µm/mm)
}
/// Tool cantilever compliance [µm/N] for stickout L (mm), modulus E (MPa), dia d (mm).
fn tool_compliance(l: f64, e: f64, d: f64) -> f64 {
    let i = std::f64::consts::PI * d.powi(4) / 64.0;
    l.powi(3) / (3.0 * e * i) * 1e3 // mm/N → µm/N
}

// ---- plant vs compensation-model parameters (calibration uncertainty) ----
struct Params {
    kc: f64,
    e_eg: f64,
    e_tool: f64,
    rail_k: f64,
    z_ram_k: f64,
}
// "True" plant (what the machine actually does).
const TRUE: Params = Params {
    kc: 900.0,
    e_eg: 35_000.0,
    e_tool: 600_000.0,
    rail_k: 150.0,
    z_ram_k: 60.0,
};
// Compensation model (calibrated, but with realistic error: Kc -15%, E_eg -14%, tool -10%, rail -10%).
const MODEL: Params = Params {
    kc: 765.0,
    e_eg: 30_000.0,
    e_tool: 540_000.0,
    rail_k: 135.0,
    z_ram_k: 54.0,
};
const TOOL_D: f64 = 2.0; // 2 mm carbide endmill
const STICKOUT: f64 = 10.0; // mm tool stickout (assumed)

/// Representative cut force (N) per move kind. Simplified engagement (ap×fz×Kc×factor); the real
/// per-tooth engagement needs the stock model (named gap). Plunge > lateral > rapid.
fn cut_force(kind: MoveKind, dz: f64, p: &Params) -> f64 {
    match kind {
        MoveKind::Rapid => 0.0,
        MoveKind::Feed => {
            if dz < -0.01 {
                p.kc * 1.0 * 0.04 * 1.5
            }
            // plunge/helix: ap 1.0, fz 0.04
            else {
                p.kc * 0.5 * 0.03 * 1.5
            } // lateral: ap 0.5, fz 0.03
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum MoveKind {
    Rapid,
    Feed,
}
struct Move {
    kind: MoveKind,
    x: f64,
    y: f64,
    z: f64,
    feed: f64,
    dz: f64,
}

fn parse_gcode(text: &str) -> Vec<Move> {
    let mut moves = Vec::new();
    let (mut x, mut y, mut z, mut feed) = (0.0, 0.0, 0.0, 0.0);
    for raw in text.lines() {
        let line = raw.split(';').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut words: BTreeMap<char, f64> = BTreeMap::new();
        let mut g: Option<i32> = None;
        for tok in line.split_whitespace() {
            let mut c = tok.chars();
            let letter = c.next().unwrap_or(' ').to_ascii_uppercase();
            let val: f64 = c.as_str().parse().unwrap_or(f64::NAN);
            match letter {
                'G' => g = Some(val as i32),
                'X' | 'Y' | 'Z' | 'F' => {
                    words.insert(letter, val);
                }
                _ => {}
            }
        }
        let g = match g {
            Some(g) => g,
            None => continue,
        };
        if g != 0 && g != 1 {
            continue;
        }
        let pz = z;
        if let Some(&v) = words.get(&'X') {
            x = v;
        }
        if let Some(&v) = words.get(&'Y') {
            y = v;
        }
        if let Some(&v) = words.get(&'Z') {
            z = v;
        }
        if let Some(&v) = words.get(&'F') {
            feed = v;
        }
        moves.push(Move {
            kind: if g == 0 {
                MoveKind::Rapid
            } else {
                MoveKind::Feed
            },
            x,
            y,
            z,
            feed,
            dz: z - pz,
        });
    }
    moves
}

/// Deflection (µm, vertical) at a move under params p: force × (machine + tool compliance).
fn deflection(m: &Move, p: &Params) -> f64 {
    let f = cut_force(m.kind, m.dz, p);
    let c = machine_compliance_z(m.x, m.y, p.e_eg, p.rail_k, p.z_ram_k)
        + tool_compliance(STICKOUT, p.e_tool, TOOL_D);
    f * c // N × µm/N = µm
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let out_path = args
        .get(1)
        .cloned()
        .unwrap_or_else(|| "/tmp/exokey_clamp_op1_compensated.gcode".to_string());
    let gcode = include_str!("fixtures/exokey_clamp_op1.gcode");
    let moves = parse_gcode(gcode);

    // Per-point: true deflection (uncompensated error) vs model prediction; compensated residual.
    let mut uncomp = Vec::new(); // |δ_true|
    let mut comp = Vec::new(); // |δ_true − δ_pred|
    let mut helped_most: Vec<(usize, f64, f64)> = Vec::new(); // (idx, uncomp, comp)
    let mut comp_lines: Vec<String> = Vec::new();
    comp_lines
        .push("; PRE-COMPENSATED by fieldsmith machine-twin (V80 model + tool deflection).".into());
    comp_lines.push("; MODEL-ACCURACY-LIMITED SIMULATION — not machine-validated. Offset = -predicted deflection (Z).".into());
    let mut mi = 0;
    for raw in gcode.lines() {
        let line = raw.split(';').next().unwrap_or("").trim();
        let is_move = line.starts_with("G0 ")
            || line.starts_with("G1 ")
            || line.starts_with("G0\t")
            || line.starts_with("G1\t");
        if is_move && mi < moves.len() {
            let m = &moves[mi];
            let d_true = deflection(m, &TRUE);
            let d_pred = deflection(m, &MODEL);
            let residual = d_true - d_pred; // actual cut error after compensating by -d_pred
            uncomp.push(d_true.abs());
            comp.push(residual.abs());
            helped_most.push((mi, d_true.abs(), residual.abs()));
            // Offset the commanded Z by -d_pred (µm → mm). The machine deflects +d_true, so the
            // actual cut lands at z - d_pred + d_true = z + residual (≈ intended).
            let z_comp = m.z - d_pred / 1000.0;
            let gstr = if m.kind == MoveKind::Rapid {
                "G0"
            } else {
                "G1"
            };
            comp_lines.push(format!(
                "{gstr} X{:.3} Y{:.3} Z{:.4} F{:.0}",
                m.x, m.y, z_comp, m.feed
            ));
            mi += 1;
        } else {
            comp_lines.push(raw.to_string());
        }
    }
    std::fs::write(&out_path, comp_lines.join("\n") + "\n").expect("write compensated gcode");

    let stats = |v: &[f64]| -> (f64, f64) {
        let max = v.iter().cloned().fold(0.0f64, f64::max);
        let rms = (v.iter().map(|x| x * x).sum::<f64>() / v.len() as f64).sqrt();
        (max, rms)
    };
    let (u_max, u_rms) = stats(&uncomp);
    let (c_max, c_rms) = stats(&comp);
    let cutting: Vec<usize> = (0..moves.len())
        .filter(|&i| moves[i].kind == MoveKind::Feed)
        .collect();
    let u_rms_cut =
        (cutting.iter().map(|&i| uncomp[i].powi(2)).sum::<f64>() / cutting.len() as f64).sqrt();
    let c_rms_cut =
        (cutting.iter().map(|&i| comp[i].powi(2)).sum::<f64>() / cutting.len() as f64).sqrt();

    println!("=== Deflection pre-compensation feasibility proof (SIMULATION, no hardware) ===");
    println!(
        "Toolpath: {} moves ({} cutting), 2 mm carbide, {:.0} mm stickout",
        moves.len(),
        cutting.len(),
        STICKOUT
    );
    println!("Model calibration error vs true plant: Kc 900->765 (-15%), E_eg 35->30 GPa (-14%),");
    println!("  tool E 600->540 GPa (-10%), rail 150->135 N/um (-10%). Residual emerges from this mismatch.");
    println!();
    println!("Predicted vertical error across the toolpath:");
    println!(
        "  UNCOMPENSATED:  max {:.1} um   RMS {:.1} um   (cutting-only RMS {:.1} um)",
        u_max, u_rms, u_rms_cut
    );
    println!(
        "  COMPENSATED:    max {:.1} um   RMS {:.1} um   (cutting-only RMS {:.1} um)",
        c_max, c_rms, c_rms_cut
    );
    println!(
        "  Improvement:    RMS {:.0}% reduction (cutting {:.0}%), max {:.0}%",
        (1.0 - c_rms / u_rms) * 100.0,
        (1.0 - c_rms_cut / u_rms_cut) * 100.0,
        (1.0 - c_max / u_max) * 100.0
    );
    println!();
    // Where it helps most: top-5 by uncompensated deflection.
    helped_most.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
    println!("Where compensation helps most (highest-deflection points):");
    for &(i, u, c) in helped_most.iter().take(5) {
        let m = &moves[i];
        println!(
            "  move {} at ({:.1},{:.1},{:.2}): {:.1} um -> {:.1} um",
            i, m.x, m.y, m.z, u, c
        );
    }
    println!();
    println!("Residual floor (NOT removed by pre-compensation):");
    println!("  Duet microstep ~1.5 um (1605 lead 5 mm / 200 steps / 16 microsteps).");
    println!("  Backlash: unmeasured (~10-50 um typical hobby screw); RRF M425 can compensate once measured.");
    println!("  Model error: the ~{:.1} um compensated RMS above IS the model-error residual (calibration-limited).", c_rms_cut);
    println!("  => real achievable compensated tolerance ~ backlash floor unless M425 + better calibration.");
    println!();
    println!(
        "Pre-compensated G-code written: {} ({} lines)",
        out_path,
        comp_lines.len()
    );
    println!();
    println!(
        "NOT VERIFIED: simulation only (no machine cut); Kc/epoxy-modulus/tool/rail assumptions;"
    );
    println!("  simplified per-move engagement (real needs stock model); Z-only compensation (V80 mapped C_z;");
    println!("  X/Y not mapped); thermal + chatter NOT compensated here (thermistor loop / SLD avoidance separate).");

    // The proof: compensation must substantially reduce the predicted error.
    assert!(
        c_rms_cut < u_rms_cut * 0.5,
        "compensation should halve cutting RMS error"
    );
    assert!(
        u_rms_cut > 10.0,
        "uncompensated error should be ~tens of um"
    );
    assert!(c_rms_cut < 10.0, "compensated error should be ~few um");
}
