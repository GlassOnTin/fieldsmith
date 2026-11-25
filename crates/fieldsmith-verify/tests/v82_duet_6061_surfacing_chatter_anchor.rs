//! V82 — Duet 2 WiFi 6061-T6 Surfacing & Slot-Ramp Chatter Empirical Anchor (2026-11-25).
//!
//! Anchors the Machine Twin (`fieldsmith_solve::machine` -> `fieldsmith-core` -> CLI/WASM/MCP) to
//! the 2026-11-25 physical 6061-T6 fixture-pocket surfacing cut on Ian's home-built Duet 2 WiFi
//! router (`M208 X0:300 Y0:320 Z0:100` over the `600 x 600 x 15 mm` base plate, HTCNC 4.0 kW
//! water-cooled spindle, `⌀ 8.0 x 60 mm` 3-flute DLC flat endmill at ~24 mm stickout):
//! 1. Row 1 (`Y = 4.0`) 20 mm linear X-ramp (`F500`) in 100% WOC (`8.0 mm`, 180 deg wrap) + axial
//!    ramp (`dz = -0.80 mm`) exceeds the regenerative chatter threshold (`U_chat >= 1.0x`).
//! 2. Row 2..58 open-side stepover passes (`5.5 mm` = `68.75%` WOC, `dz = 0`) drop well below
//!    threshold (`0` chatter-hazard moves, matching silent bench cutting).
//! 3. Bidirectional zig-zag (`-X` climb / `+X` conventional) flags spindle-nod finish risk, while
//!    the `0.05 mm` unidirectional `-X` climb finish pass (`op1c`) has `0` hazard moves and `0 mm`
//!    conventional cutting.

use std::path::PathBuf;

use fieldsmith_core::contracts::verify_document;
use fieldsmith_core::Resolution;
use fieldsmith_doc::fsm;
use fieldsmith_solve::machine::{
    compensate, duet_6061_finish_cutting, duet_6061_surfacing_cutting, duet_6061_surfacing_tool,
    duet_home_made, duet_home_made_calibrated, CutMode,
};
use fieldsmith_verify::{Check, Report};

const SURFACING_OP1B: &str = include_str!("../examples/fixtures/duet_6061_surfacing_op1b.gcode");
const FINISH_OP1C: &str = include_str!("../examples/fixtures/duet_6061_finish_op1c.gcode");

#[test]
fn v82_report() {
    let mut r = Report::new(
        "V82",
        "Duet 2 WiFi 6061-T6 Surfacing: 2D Swept-Stock Engagement, Slot-Ramp Chatter & Climb/Conventional Anchor",
    );

    // 1. Calibrated physical envelope & spindle vs preserved V80/V81 `duet_home_made`
    let legacy = duet_home_made();
    let plant = duet_home_made_calibrated();
    r.check(Check::absolute(
        "Calibrated Duet M208 X travel (300 mm over 600 mm X-bridge)",
        300.0,
        plant.envelope_mm[0],
        "mm",
        0.0,
    ));
    r.check(Check::absolute(
        "Calibrated Duet M208 Y travel (320 mm)",
        320.0,
        plant.envelope_mm[1],
        "mm",
        0.0,
    ));
    r.check(Check::absolute(
        "Calibrated HTCNC 4.0KWS1 water-cooled spindle power",
        4.0,
        plant.spindle.power_kw,
        "kW",
        0.0,
    ));
    r.check(Check::relative(
        "X=300 right travel limit coincides with 600 mm X-bridge midspan C_z (~0.147 um/N)",
        legacy.compliance_z_um_per_n(300.0, 300.0),
        plant.compliance_z_um_per_n(300.0, 300.0),
        "um/N",
        1e-9,
    ));

    // 2. Pass 2 zig-zag surfacing (`op1b`, 0.30 mm DOC, 11,000 RPM, 5.5 mm stepover)
    let tool = duet_6061_surfacing_tool();
    let cut_rough = duet_6061_surfacing_cutting();
    let surf = compensate(
        &plant,
        &tool,
        &cut_rough,
        SURFACING_OP1B,
        0.15,
        21,
        21,
        None,
    );

    r.check(Check::absolute(
        "Tooth-passing frequency at 11,000 RPM x 3 flutes",
        550.0,
        surf.engagement.tooth_passing_hz,
        "Hz",
        1e-6,
    ));
    r.check(Check::absolute(
        "Row 1 buried 100%-WOC linear X-ramp move count (G1 X24 Y4 Z-0.6 F500)",
        1.0,
        surf.engagement.slot_ramp_moves as f64,
        "moves",
        0.0,
    ));
    r.check(Check::absolute(
        "Row 1 slot-ramp exceeds regenerative chatter limit (U_chat >= 1.0x)",
        1.0,
        if surf.engagement.max_chatter_risk >= 1.0
            && surf
                .points
                .iter()
                .any(|p| p.cut_mode == CutMode::SlotRamp && p.chatter_risk >= 1.0)
        {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "Row 2..58 open-side 69% stepover chatter-hazard moves (silent cut on bench)",
        0.0,
        surf.engagement.open_step_chatter_moves as f64,
        "moves",
        0.0,
    ));
    r.check(Check::relative(
        "Swept-disk mean open-stepover radial immersion vs 5.5 / 8.0 mm (68.75%)",
        68.75,
        surf.engagement.mean_open_woc_pct,
        "%",
        0.04,
    ));
    r.check(Check::absolute(
        "Zig-zag raster mixes -X climb and +X conventional (flags spindle-nod banding)",
        1.0,
        if surf.engagement.bidirectional_nod_risk
            && surf.engagement.climb_frac_pct > 45.0
            && surf.engagement.conventional_frac_pct > 40.0
        {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));

    // 3. Unidirectional -X climb finish pass (`op1c`, 0.05 mm skim, 12,000 RPM, 5.0 mm stepover)
    let cut_finish = duet_6061_finish_cutting();
    let fin = compensate(&plant, &tool, &cut_finish, FINISH_OP1C, 0.15, 21, 21, None);
    r.check(Check::absolute(
        "Unidirectional -X climb finish pass chatter-hazard moves (0.05 mm skim)",
        0.0,
        fin.engagement.chatter_hazard_moves as f64,
        "moves",
        0.0,
    ));
    r.check(Check::absolute(
        "Unidirectional -X climb finish conventional cutting length (lifted G0 return)",
        0.0,
        fin.engagement.conventional_cutting_mm,
        "mm",
        1e-6,
    ));

    // 4. End-to-end literate `.fsm` sheet verification (`duet-6061-surfacing.fsm`, Gate 1 & Gate 5)
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let sheet_path = repo_root.join("examples/machine-twin/duet-6061-surfacing.fsm");
    let raw_fsm = std::fs::read_to_string(&sheet_path).expect("read duet-6061-surfacing.fsm");
    let mut doc = fsm::parse(&raw_fsm).expect("parse duet-6061-surfacing.fsm");
    if let Some(mb) = doc.machine_block.as_mut() {
        if let Some(rel) = mb.gcode_path.clone() {
            mb.gcode_path = Some(repo_root.join(rel).to_string_lossy().into_owned());
        }
    }
    let (_analysis, _graded, vrep) =
        verify_document(&doc, Some(&raw_fsm), Resolution::Dofs(10_000), || 0.0)
            .expect("verify_document on duet-6061-surfacing.fsm");
    r.check(Check::absolute(
        "Literate duet-6061-surfacing.fsm @assert contracts passed",
        6.0,
        vrep.passed as f64,
        "asserts",
        0.0,
    ));

    r.section(
        "Empirical anchor (2026-11-25 6061-T6 pocket surfacing)",
        format!(
            "Calibrated Duet 2 WiFi preset (`duet_6061_surfacing`): 300 x 320 x 100 mm active M208 \
             travel over the 600 x 600 x 15 mm 6061-T6 bed, HTCNC 4.0 kW spindle, ⌀ 8.0 x 60 mm \
             3-flute DLC flat endmill (~24 mm stickout, C_tool = {:.3} um/N). On `op1b` (0.30 mm \
             DOC, 11,000 RPM = {:.0} Hz tooth-passing, 5.5 mm stepover): the 2D swept-disk Z-buffer \
             isolates the single Row 1 100%-WOC + axial ramp move (`U_chat = {:.2}x >= 1.0x`), while \
             all open-stepover rows (`{:.1}%` mean WOC) stay at `U_chat <= {:.2}x` (`0` hazard moves). \
             Zig-zag rastering splits `{:.1}%` `-X` climb vs `{:.1}%` `+X` conventional cutting \
             (`bidirectional_nod_risk = true`). Switching to `op1c` (`0.05 mm` skim, unidirectional \
             `-X` climb with lifted `G0` return) drops peak `U_chat` to `{:.2}x` (`0` hazard moves) \
             and conventional cutting to `{:.1} mm` (`100%` climb).",
            tool.compliance_um_per_n(),
            surf.engagement.tooth_passing_hz,
            surf.engagement.max_chatter_risk,
            surf.engagement.mean_open_woc_pct,
            surf.engagement.max_open_step_chatter_risk,
            surf.engagement.climb_frac_pct,
            surf.engagement.conventional_frac_pct,
            fin.engagement.max_chatter_risk,
            fin.engagement.conventional_cutting_mm,
        ),
    );
    r.section(
        "Assumptions / not verified",
        "2D swept-disk stock Z-buffer assumes flat pre-pass stock at Z_cut + a_p for single-level \
         surfacing passes and G90 linear G0/G1 moves. Chatter risk uses a zero-order Altintas \
         regenerative prior (modal damping zeta = 0.045, ER20 collet/spindle-nose compliance \
         0.035 um/N + 1.35x tool cantilever + 8% gantry lateral coupling, K_c = 900 MPa) rather \
         than a tap-test measured spindle/bridge FRF; full speed-dependent stability lobes, live \
         thermistor reads, and capacitance-probe closure remain Tier 4 hardware items.",
    );
    r.finish();
}
