//! V81 — CNC Machine Twin: reusable machine model + deflection pre-compensation feature.
//!
//! Verifies the engine (`fieldsmith_solve::machine`) abstracted from the V80 machine model + Q17
//! compensation proofs: position-dependent X/Y/Z compliance maps, estimated modes, the lumped
//! thermal-drift loop, vector deflection pre-compensation, and the `.fsm machine` statement + core
//! bridge (gate 1 reachability). Model-accuracy-limited simulation — real thermistors / tap-test FRF
//! are Tier 4 (Ian's hardware), named not built. See docs/design/cnc-machine-twin.md.

use fieldsmith_core::machine_bridge::solve_machine;
use fieldsmith_doc::fsm;
use fieldsmith_solve::machine::{
    compensate, duet_home_made, thermal_offset_um, Cutting, ThermalState, ToolModel,
};
use fieldsmith_verify::{Check, Report};

const GCODE: &str = "G21\nG90\nG0 X300 Y300 Z6 F2200\nG1 Z-1 F110\nG1 X550 Y300 Z-1 F420\nG1 X300 Y550 Z-1 F420\nG1 X50 Y50 Z-1 F420\n";

#[test]
fn v81_report() {
    let mut r = Report::new(
        "V81",
        "CNC Machine Twin: Machine Model + Deflection Pre-Compensation (X/Y/Z + Thermal)",
    );
    let plant = duet_home_made();
    let tool = ToolModel::default();
    let cutting = Cutting::default();

    // ---- compliance maps -----------------------------------------------------------------------
    let cz_center = plant.compliance_z_um_per_n(300.0, 300.0);
    let cz_corner = plant.compliance_z_um_per_n(50.0, 50.0);
    r.check(Check::absolute(
        "Z compliance: center most compliant (X-bridge midspan)",
        1.0,
        if cz_center > cz_corner { 1.0 } else { 0.0 },
        "-",
        0.0,
    ));
    r.check(Check::relative(
        "Z compliance center matches V80 (~0.147 µm/N)",
        0.147,
        cz_center,
        "µm/N",
        0.10,
    ));
    let cx_center = plant.compliance_x_um_per_n(300.0, 300.0);
    let cx_edge = plant.compliance_x_um_per_n(50.0, 300.0);
    let cy_center = plant.compliance_y_um_per_n(300.0, 350.0);
    let cy_edge = plant.compliance_y_um_per_n(300.0, 50.0);
    r.check(Check::absolute(
        "X/Y compliance positive + position-dependent (midspan weakest)",
        1.0,
        if cx_center > cx_edge && cx_edge > 0.0 && cy_center > cy_edge && cy_edge > 0.0 {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    let map = plant.compliance_map(11, 11);
    r.check(Check::absolute(
        "Compliance map grid populated (11×11)",
        121.0,
        map.values.len() as f64,
        "cells",
        0.0,
    ));

    // ---- modes ---------------------------------------------------------------------------------
    let modes = plant.modes();
    let gantry = modes
        .iter()
        .find(|m| m.name.contains("gantry"))
        .map(|m| m.freq_hz)
        .unwrap_or(0.0);
    r.check(Check::absolute(
        "Three estimated modes; gantry vertical is the lowest (chatter-driving)",
        1.0,
        if modes.len() == 3 && gantry > 0.0 && modes.iter().all(|m| m.freq_hz >= gantry - 1e-6) {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));

    // ---- thermal loop --------------------------------------------------------------------------
    let hot = ThermalState {
        spindle_c: 25.0,
        gantry_c: 25.0,
        bed_c: 25.0,
        screw_c: 25.0,
        ..Default::default()
    };
    let off = thermal_offset_um(&plant, &hot, 600.0, 600.0, 0.0);
    r.check(Check::relative(
        "Thermal drift α·L·ΔT: ~69 µm over 600 mm Al at +5 °C",
        69.0,
        off[0],
        "µm",
        0.05,
    ));

    // ---- compensation --------------------------------------------------------------------------
    let r_cold = compensate(&plant, &tool, &cutting, GCODE, 0.15, 11, 11, None);
    r.check(Check::absolute(
        "Compensation reduces deflection error (>50%, model-error-limited)",
        1.0,
        if r_cold.stats.uncomp_rms_um > 5.0
            && r_cold.stats.comp_rms_um < r_cold.stats.uncomp_rms_um * 0.5
        {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "Compensated G-code offsets X/Y/Z (not Z-only)",
        1.0,
        if r_cold.compensated_gcode.contains("PRE-COMPENSATED")
            && r_cold.points.iter().any(|p| {
                p.cutting
                    && p.deflection_vec_um[0].abs() > 0.0
                    && p.deflection_vec_um[1].abs() > 0.0
            })
        {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    let r_hot_perfect = compensate(&plant, &tool, &cutting, GCODE, 0.0, 11, 11, Some(&hot));
    r.check(Check::absolute(
        "Perfect model fully compensates thermal drift (residual ~0)",
        1.0,
        if r_hot_perfect.thermal_peak_um > 60.0 && r_hot_perfect.stats.comp_rms_um < 1e-6 {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "Thermal loop status flips to active when thermistors supplied",
        1.0,
        if r_hot_perfect.loops.thermal.contains("active") {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));

    // ---- .fsm machine statement + core bridge (gate 1) -----------------------------------------
    // The .fsm is line-oriented, so the toolpath travels as a gcode="path" attribute (the CLI/native
    // host reads it); inline multi-line gcode is supplied by the browser workbench, not the .fsm.
    let gcode_path = std::env::temp_dir().join("v81_machine_twin_toolpath.gcode");
    std::fs::write(&gcode_path, GCODE).expect("write temp toolpath");
    let src = format!(
        "fieldsmith 1\nname \"machine twin v81\"\nmachine preset=duet_home_made gcode={:?}\n",
        gcode_path.to_str().unwrap()
    );
    let doc = fsm::parse(&src).expect("parse machine .fsm");
    r.check(Check::absolute(
        ".fsm machine statement parses into machine_block",
        1.0,
        if doc.machine_block.is_some() {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    let printed = fsm::print(&doc);
    let reparsed = fsm::parse(&printed).expect("round-trip parse");
    r.check(Check::absolute(
        ".fsm machine statement round-trips (print -> parse)",
        1.0,
        if reparsed.machine_block.as_ref().map(|m| m.preset.clone())
            == Some("duet_home_made".to_string())
        {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    let bridged = solve_machine(doc.machine_block.as_ref().unwrap()).expect("core bridge solve");
    r.check(Check::absolute(
        "Core bridge solves geometry-free machine sheet (gate 1 CLI/.fsm leg)",
        1.0,
        if bridged.stats.n_cutting > 0 && !bridged.compliance_map_x.values.is_empty() {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));

    r.section(
        "Feature",
        "The Machine Twin abstracts the V80 machine structural model + Q17 deflection-compensation \
         proofs into a reusable feature: a generalized MachinePlant (any spec via JSON or the \
         duet_home_made preset) -> position-dependent X/Y/Z tool-point compliance maps + estimated \
         modes; compensate(plant, tool, cutting, gcode, model_error, thermal) -> per-axis deflection \
         field + pre-compensated G-code (X/Y/Z offset) + residual stats. Reachable from the browser \
         workbench (solveMachineTwin WASM + deep link ?machine-twin=exokey-clamp), a .fsm `machine` \
         statement (core Analysis.machine dispatch), the CLI `machine` verb, and the MCP \
         solve_machine_twin tool. The thermal-drift loop is lumped/empirical (α·L·ΔT from simulated \
         thermistors); real sensors + tap-test FRF are Tier 4.",
    );
    r.section(
        "Results (Ian's Duet, exokey-style toolpath)",
        format!(
            "Z compliance center {:.3} µm/N (corner {:.3}); X center {:.3}, Y center {:.3} µm/N. \
             Modes: gantry vertical {:.0} Hz (lowest, chatter-driving), X/Y bridge bending higher. \
             Thermal +5 °C -> {:.0} µm X/Y drift over 600 mm. Compensation: uncompensated RMS \
             {:.1} µm -> compensated {:.1} µm ({:.0}% reduction, model_error 15%); a perfect model \
             fully compensates the thermal drift. Residual floor: microstep ~1.6 µm + backlash + \
             model error.",
            cz_center,
            cz_corner,
            cx_center,
            cy_center,
            gantry,
            off[0],
            r_cold.stats.uncomp_rms_um,
            r_cold.stats.comp_rms_um,
            r_cold.stats.improvement_pct,
        ),
    );
    r.section(
        "Assumptions / not verified",
        "Model-accuracy-limited SIMULATION (no machine cut). Assumed: Kc 900 MPa, epoxy-granite E \
         35 GPa, tool E 600 GPa / 2 mm / 10 mm stickout, rail 150 N/µm, CTE Al 23e-6 / steel 12e-6, \
         cut-force split Fx:Fy:Fz 0.5:0.3:0.7. The compliance is a reduced-order beam-section + \
         lumped-joint model (V80 ruled out machine-scale continuum FEM under the memory cap). Not \
         verified: real thermistor/capacitance sensor integration (Tier 4), machine-validated FRF / \
         chatter SLD (tap-test), the live flash-tier browser student + MCP co-pilot passes. The \
         thermal loop is simulated with editable thermistor inputs; capacitance closure is pending \
         hardware. Backlash is unmeasured (RRF M425 compensates once measured).",
    );
    r.finish();
}
