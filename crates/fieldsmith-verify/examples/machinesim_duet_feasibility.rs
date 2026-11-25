//! Machine-twin design-spike feasibility proof: Duet CNC digital twin — envelope + toolpath verify.
//!
//! This is the SMALLEST feasibility proof for the physics-coupled machine-simulation architecture
//! (see docs/design/cnc-machine-twin.md). It models the Duet 2 WiFi as a fitted plant (datasheet
//! parameters here; empirical rigidity/backlash/chatter closure is the design, NOT implemented) and
//! verifies the exokey §4.2 G10 clamp Op-1 toolpath against it: work-envelope / reach / feed / Z /
//! tool checks. This is the geometric verification core; the FEM-coupled deflection/chatter layer
//! is sketched in the design doc and stubbed below (clearly marked not-implemented).
//!
//! Run: cargo run -p fieldsmith-verify --example machinesim_duet_feasibility
//! No FEM solve, no memory cap needed (pure G-code parsing + bounds checks). No machine operation.

use std::collections::BTreeMap;

// ---- Machine plant data model (seed of the proposed fieldsmith-machine crate) ----

/// One Cartesian axis: travel envelope + dynamics + fitted structural parameters.
#[derive(Clone, Debug)]
#[allow(dead_code)]
struct Axis {
    name: &'static str,
    min_mm: f64,
    max_mm: f64,
    feed_max_mm_min: f64,  // max cutting feed
    rapid_max_mm_min: f64, // max rapid (G0)
    // Fitted-plant parameters (empirical closure, anisoptera-style). Datasheet/placeholder here;
    // measured + fitted in the implementation. NOT used by the geometric proof below.
    stiffness_n_per_mm: f64, // structural rigidity (gantry/ballscrew/frame), N/mm
    backlash_mm: f64,        // reversal lost motion
    damping_ratio: f64,      // modal damping for chatter FRF
}

/// Spindle plant: speed range, power, torque curve, runout.
#[derive(Clone, Debug)]
#[allow(dead_code)]
struct Spindle {
    rpm_max: f64,
    power_kw: f64,
    runout_um: f64, // tool-tip runout (fitted)
}

/// Cutting tool.
#[derive(Clone, Debug)]
#[allow(dead_code)]
struct Tool {
    diameter_mm: f64,
    flutes: u32,
    material: &'static str,
}

/// The machine as a fitted plant (mirrors anisoptera's fitted aircraft plant JSON).
#[derive(Clone, Debug)]
#[allow(dead_code)]
struct MachinePlant {
    name: &'static str,
    firmware: &'static str,
    kinematics: &'static str,
    axes: [Axis; 3], // X, Y, Z
    spindle: Spindle,
    tool: Tool,
    z_probe_puck_mm: f64, // touch-plate datum puck
    z_safe_mm: f64,       // safe clearance height
    fit_pass: u32, // empirical-closure pass (0 = datasheet/analytical, like anisoptera Pass 1)
}

impl MachinePlant {
    /// Duet 2 WiFi datasheet plant (Pass 0 / analytical). Envelope from config.g M208; feeds/spindle
    /// from the exokey fr4_cnc.py verified config. Rigidity/backlash/damping are PLACEHOLDERS to be
    /// fitted by empirical closure (simulate cut -> measure -> fit), not measured here (Tier 4).
    fn duet2_wifi_datasheet() -> Self {
        MachinePlant {
            name: "Duet 2 WiFi CNC (cnc organ)",
            firmware: "RepRapFirmware 3.6",
            kinematics: "Cartesian gantry, 3-axis, G54 work coords",
            axes: [
                Axis {
                    name: "X",
                    min_mm: 0.0,
                    max_mm: 450.0,
                    feed_max_mm_min: 420.0,
                    rapid_max_mm_min: 2200.0,
                    stiffness_n_per_mm: f64::NAN,
                    backlash_mm: f64::NAN,
                    damping_ratio: f64::NAN,
                },
                Axis {
                    name: "Y",
                    min_mm: 0.0,
                    max_mm: 320.0,
                    feed_max_mm_min: 420.0,
                    rapid_max_mm_min: 2200.0,
                    stiffness_n_per_mm: f64::NAN,
                    backlash_mm: f64::NAN,
                    damping_ratio: f64::NAN,
                },
                // Z travel 100 mm; work datum Z=0 on stock top, cut plunges negative into stock.
                Axis {
                    name: "Z",
                    min_mm: -100.0,
                    max_mm: 100.0,
                    feed_max_mm_min: 110.0,
                    rapid_max_mm_min: 2200.0,
                    stiffness_n_per_mm: f64::NAN,
                    backlash_mm: f64::NAN,
                    damping_ratio: f64::NAN,
                },
            ],
            spindle: Spindle {
                rpm_max: 24000.0,
                power_kw: 4.0,
                runout_um: f64::NAN,
            }, // HTCNC 4.0KWS1 VFD
            tool: Tool {
                diameter_mm: 2.0,
                flutes: 2,
                material: "diamond-cut flat carbide",
            },
            z_probe_puck_mm: 18.95,
            z_safe_mm: 6.0,
            fit_pass: 0,
        }
    }
}

// ---- Toolpath representation + G-code parser ----

#[derive(Clone, Copy, Debug, PartialEq)]
enum MoveKind {
    Rapid,
    Feed,
}

#[derive(Clone, Copy, Debug)]
#[allow(dead_code)] // x/y/z retained per-move for the FEM-coupled cut-force layer (design)
struct Move {
    kind: MoveKind,
    x: f64,
    y: f64,
    z: f64,
    feed_mm_min: f64,
}

#[derive(Clone, Debug, Default)]
struct Toolpath {
    moves: Vec<Move>,
    bounds_min: [f64; 3],
    bounds_max: [f64; 3],
    spindle_rpm: f64,
    n_rapid: usize,
    n_feed: usize,
}

/// Parse a RepRapFirmware G-code file (G21 mm / G90 absolute / G94 feed-per-min, as the exokey
/// generator emits). Extracts G0/G1 linear moves with modal X/Y/Z/F, tracks bounds + spindle.
/// Skips comments, modal setup (G17/G21/G54/G90/G94), dwell (G4), spindle (M3/M5), work-offset
/// (G10 L2). Arc moves (G2/G3) are not present in this 2.5D job; flagged if encountered.
fn parse_gcode(text: &str) -> Toolpath {
    let mut tp = Toolpath {
        bounds_min: [f64::INFINITY; 3],
        bounds_max: [f64::NEG_INFINITY; 3],
        ..Default::default()
    };
    let (mut x, mut y, mut z) = (0.0f64, 0.0f64, 0.0f64);
    let mut feed = 0.0f64;
    for raw in text.lines() {
        let line = raw.split(';').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut words: BTreeMap<char, f64> = BTreeMap::new();
        let mut gcode: Option<i32> = None;
        let mut mcode: Option<i32> = None;
        for tok in line.split_whitespace() {
            let mut chars = tok.chars();
            let letter = chars.next().unwrap_or(' ');
            let val: f64 = chars.as_str().parse().unwrap_or(f64::NAN);
            match letter.to_ascii_uppercase() {
                'G' => gcode = Some(val as i32),
                'M' => mcode = Some(val as i32),
                'X' | 'Y' | 'Z' | 'F' | 'S' => {
                    words.insert(letter.to_ascii_uppercase(), val);
                }
                _ => {}
            }
        }
        if let Some(m) = mcode {
            if m == 3 {
                tp.spindle_rpm = words.get(&'S').copied().unwrap_or(tp.spindle_rpm);
            }
            continue; // M3/M5 spindle, no motion
        }
        let g = match gcode {
            Some(g) => g,
            None => continue,
        };
        match g {
            0 | 1 => {
                // The exokey 2.5D job prefixes every move with G0/G1; modal G inheritance (a bare
                // X/Y/Z line reusing the last G) is a general-parser concern, not exercised here.
                let kind = if g == 0 {
                    MoveKind::Rapid
                } else {
                    MoveKind::Feed
                };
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
                tp.moves.push(Move {
                    kind,
                    x,
                    y,
                    z,
                    feed_mm_min: feed,
                });
                for (i, c) in [x, y, z].iter().enumerate() {
                    tp.bounds_min[i] = tp.bounds_min[i].min(*c);
                    tp.bounds_max[i] = tp.bounds_max[i].max(*c);
                }
                match kind {
                    MoveKind::Rapid => tp.n_rapid += 1,
                    MoveKind::Feed => tp.n_feed += 1,
                }
            }
            2 | 3 => { /* arcs: not present in this 2.5D job; would need tessellation */ }
            10 | 17 | 21 | 54 | 90 | 94 => { /* modal setup / work offset: no motion */ }
            4 => { /* dwell */ }
            _ => {}
        }
    }
    tp
}

// ---- Verification against the machine plant ----

#[derive(Debug)]
struct Check {
    name: String,
    pass: bool,
    detail: String,
}

fn verify(plant: &MachinePlant, tp: &Toolpath, stock_thickness_mm: f64) -> Vec<Check> {
    let mut checks = Vec::new();
    let [x, y, z] = [&plant.axes[0], &plant.axes[1], &plant.axes[2]];
    // 1. Work envelope / reach: tool-center bounds within axis travel (X/Y absolute; Z span).
    for (i, ax) in plant.axes.iter().enumerate() {
        let lo = tp.bounds_min[i];
        let hi = tp.bounds_max[i];
        let within = lo >= ax.min_mm - 1e-6 && hi <= ax.max_mm + 1e-6;
        checks.push(Check {
            name: format!("{} envelope/reach", ax.name),
            pass: within,
            detail: format!(
                "toolpath {:.3}..{:.3} mm vs travel {:.1}..{:.1} mm",
                lo, hi, ax.min_mm, ax.max_mm
            ),
        });
    }
    // 2. Tool reach + contour sweep: the reach constraint is the tool CENTER within axis travel.
    //    Contour/profile milling legitimately sweeps the cut +/- tool radius beyond the center
    //    path (half the tool exits the part edge), so the swept cut extending past the work origin
    //    is normal — it requires the stock to be placed with >= tool-radius margin from the bed
    //    edge (a fixture/setup constraint), not a toolpath error.
    let r = plant.tool.diameter_mm / 2.0;
    let reach_x = tp.bounds_min[0] >= x.min_mm - 1e-6 && tp.bounds_max[0] <= x.max_mm + 1e-6;
    let reach_y = tp.bounds_min[1] >= y.min_mm - 1e-6 && tp.bounds_max[1] <= y.max_mm + 1e-6;
    checks.push(Check { name: "tool reach (center within travel) + contour sweep".into(), pass: reach_x && reach_y,
        detail: format!("center within travel; contour sweeps X {:.2}..{:.2} / Y {:.2}..{:.2} (±{:.1} mm radius; stock needs ≥r bed-edge margin)",
            tp.bounds_min[0] - r, tp.bounds_max[0] + r, tp.bounds_min[1] - r, tp.bounds_max[1] + r, r) });
    // 3. Feed limits: cutting feeds <= axis feed_max; rapids <= rapid_max.
    let max_feed = tp
        .moves
        .iter()
        .filter(|m| m.kind == MoveKind::Feed)
        .map(|m| m.feed_mm_min)
        .fold(0.0f64, f64::max);
    let max_rapid = tp
        .moves
        .iter()
        .filter(|m| m.kind == MoveKind::Rapid)
        .map(|m| m.feed_mm_min)
        .fold(0.0f64, f64::max);
    checks.push(Check {
        name: "cutting feed <= axis max".into(),
        pass: max_feed <= x.feed_max_mm_min + 1e-6,
        detail: format!(
            "max cut feed {:.0} vs {:.0} mm/min",
            max_feed, x.feed_max_mm_min
        ),
    });
    checks.push(Check {
        name: "rapid <= axis max".into(),
        pass: max_rapid <= x.rapid_max_mm_min + 1e-6,
        detail: format!(
            "max rapid {:.0} vs {:.0} mm/min",
            max_rapid, x.rapid_max_mm_min
        ),
    });
    // 4. Z cut depth: plunges through the stock (cut min Z <= -stock_thickness) but within Z travel.
    let cut_min_z = tp.bounds_min[2];
    let through_stock = cut_min_z <= -stock_thickness_mm + 0.05;
    checks.push(Check {
        name: "Z cuts through stock".into(),
        pass: through_stock,
        detail: format!(
            "min Z {:.3} mm vs stock {:.2} mm (datum Z=0 on top)",
            cut_min_z, stock_thickness_mm
        ),
    });
    // 5. Spindle speed within plant range.
    checks.push(Check {
        name: "spindle RPM within range".into(),
        pass: tp.spindle_rpm <= plant.spindle.rpm_max + 1e-6,
        detail: format!(
            "programmed {:.0} vs max {:.0} RPM",
            tp.spindle_rpm, plant.spindle.rpm_max
        ),
    });
    // 6. Safe-Z clearance present (rapids reach >= z_safe).
    let max_z = tp.bounds_max[2];
    checks.push(Check {
        name: "safe-Z clearance reached".into(),
        pass: max_z >= plant.z_safe_mm - 1e-6,
        detail: format!("max Z {:.3} vs safe {:.1} mm", max_z, plant.z_safe_mm),
    });
    let _ = (y, z);
    checks
}

fn main() {
    let gcode = include_str!("fixtures/exokey_clamp_op1.gcode");
    let plant = MachinePlant::duet2_wifi_datasheet();
    let tp = parse_gcode(gcode);
    let stock_thickness = 2.0;

    println!("=== Duet CNC machine-twin feasibility proof (design spike, geometric core) ===");
    println!(
        "Machine: {} | {} | {}",
        plant.name, plant.firmware, plant.kinematics
    );
    println!("Fit pass: {} (datasheet/analytical; rigidity/backlash/chatter NOT fitted — Tier 4 measurement pending)", plant.fit_pass);
    println!(
        "Toolpath: {} moves ({} rapid, {} feed), spindle {:.0} RPM",
        tp.moves.len(),
        tp.n_rapid,
        tp.n_feed,
        tp.spindle_rpm
    );
    println!(
        "Bounds (mm): X {:.3}..{:.3} | Y {:.3}..{:.3} | Z {:.3}..{:.3}",
        tp.bounds_min[0],
        tp.bounds_max[0],
        tp.bounds_min[1],
        tp.bounds_max[1],
        tp.bounds_min[2],
        tp.bounds_max[2]
    );
    println!("\n--- Verification against the machine plant ---");
    let checks = verify(&plant, &tp, stock_thickness);
    let mut all_pass = true;
    for c in &checks {
        println!(
            "  [{}] {} — {}",
            if c.pass { "PASS" } else { "FAIL" },
            c.name,
            c.detail
        );
        all_pass &= c.pass;
    }
    println!(
        "\nGeometric verification: {}",
        if all_pass { "PASS" } else { "FAIL" }
    );

    println!("\n--- FEM-coupled physics layer (DESIGN ONLY — NOT implemented in this spike) ---");
    println!("  [stub] cut force model: chip load x specific cutting energy Kc(G10) -> Fx,Fy,Fz");
    println!(
        "  [stub] machine deflection: tool-tip displacement = F / k_machine (fitted rigidity)"
    );
    println!(
        "  [stub] chatter stability lobes: machine FRF (fieldsmith modal FEM + fitted damping)"
    );
    println!("  [stub] workpiece deflection: clamp plate under cut force (fieldsmith analyse)");
    println!("  [stub] empirical closure: simulate cut -> measure heightmap/metrology -> fit plant (Pass 1->2->3)");
    println!(
        "\nThese are the novel physics-coupled core sketched in docs/design/cnc-machine-twin.md;"
    );
    println!("this proof demonstrates only the geometric envelope/reach/feed verification seed.");
}
