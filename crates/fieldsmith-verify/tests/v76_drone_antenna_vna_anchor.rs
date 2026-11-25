//! V76 — T16 dual-band drone-antenna VNA workbench: import → anchor → compare flow.
//!
//! Software prep for anchoring the Gemini dual-band antenna model (868.9 MHz sub-GHz +
//! 2404.5 / 2482.5 MHz 2.4 GHz ELRS) to *measured* bench VNA traces. The `.s1p`/`.s2p` import path
//! (`parse_touchstone_vna`) and the model solver (`analyze_drone_antenna`) are already shipped (V59);
//! this rung adds the anchor (`anchor_drone_antenna_to_trace`) and compare (`compare_vna_traces`)
//! halves and proves the end-to-end flow on a CLEARLY-LABELLED SYNTHETIC reference trace.
//!
//! NOT A MEASUREMENT: the reference trace below is model-generated (the default build's own sweep
//! written to a Touchstone `.s1p` and re-imported). It stands in for a future bench capture so the
//! path is proven before VNA hardware arrives. The real over-the-air measurement needs the rig in
//! the T16 case-study rig plan (instrument + SOLT calibration + feed fixture + Ian's hardware list);
//! that gap is named in the report. The engine treats a real trace and this synthetic one identically.

use fieldsmith_solve::antenna::{
    analyze_drone_antenna, anchor_drone_antenna_to_trace, compare_vna_traces,
    format_touchstone_s2p, parse_touchstone_vna, DroneAntennaDesignSpec,
};
use fieldsmith_verify::{Check, Report};

/// Build a labelled SYNTHETIC 1-port Touchstone `.s1p` (MHz, magnitude/angle, 50 Ω) from a model
/// report's dual-band sweep. Explicitly commented as model-generated, NOT a measured trace.
fn synthetic_reference_s1p(spec: &DroneAntennaDesignSpec) -> String {
    let rep = analyze_drone_antenna(spec);
    let mut out = String::from(
        "! SYNTHETIC REFERENCE TRACE — model-generated, NOT a measured antenna trace.\n\
         ! Reference antenna: default 4in DeadCat Gemini dual-band build (rear TPU V-dipole pod).\n\
         ! Purpose: prove the T16 import -> anchor -> compare flow before VNA hardware arrives.\n\
         ! Replace with a real bench .s1p/.s2p captured per the T16 measurement rig plan.\n\
         # MHz S MA R 50\n",
    );
    for pt in rep.low_band_sweep.iter().chain(rep.high_band_sweep.iter()) {
        let ang_deg = pt.gamma_im.atan2(pt.gamma_re).to_degrees();
        out.push_str(&format!(
            "{:.4} {:.6} {:.4}\n",
            pt.freq_ghz * 1000.0,
            pt.gamma_mag,
            ang_deg
        ));
    }
    out
}

/// Markdown table of the per-band before/after comparison.
fn compare_table(
    before: &fieldsmith_solve::antenna::VnaTraceCompareReport,
    after: &fieldsmith_solve::antenna::VnaTraceCompareReport,
) -> String {
    let mut s = String::from(
        "| Band | Resonance sim→meas (GHz) | Detune before→after (MHz) | S₁₁ at target sim/meas (dB) | VSWR sim/meas | RMS S₁₁ error before→after (dB) |\n\
         | :-- | :-- | --: | :-- | :-- | --: |\n",
    );
    for (b, a) in [
        (&before.low_band, &after.low_band),
        (&before.high_band, &after.high_band),
    ] {
        s.push_str(&format!(
            "| {} | {:.4} → {:.4} | {:+.1} → {:+.1} | {:.1} / {:.1} | {:.2} / {:.2} | {:.2} → {:.2} |\n",
            a.band_label,
            a.sim_resonant_ghz,
            a.meas_resonant_ghz,
            b.resonant_detuning_mhz,
            a.resonant_detuning_mhz,
            a.s11_sim_db,
            a.s11_meas_db,
            a.vswr_sim,
            a.vswr_meas,
            b.rms_s11_err_db,
            a.rms_s11_err_db,
        ));
    }
    s
}

#[test]
fn v76_report() {
    let mut r = Report::new(
        "V76",
        "T16 Drone-Antenna VNA Workbench: Import → Anchor → Compare on a Labelled Synthetic Reference",
    );

    // ---- 1. Build + import the labelled synthetic reference .s1p ------------------------------
    let reference_spec = DroneAntennaDesignSpec::default();
    let reference_report = analyze_drone_antenna(&reference_spec);
    let s1p = synthetic_reference_s1p(&reference_spec);
    let meas = parse_touchstone_vna(&s1p).expect("import synthetic reference .s1p");
    let n_expected = reference_report.low_band_sweep.len() + reference_report.high_band_sweep.len();
    r.check(Check::absolute(
        "Synthetic reference .s1p imports all sweep points (MHz MA R 50)",
        n_expected as f64,
        meas.len() as f64,
        "pts",
        0.0,
    ));
    r.check(Check::absolute(
        "Reference trace is labelled SYNTHETIC (not a measurement)",
        1.0,
        if s1p.contains("SYNTHETIC REFERENCE") && s1p.contains("NOT a measured") {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));

    // ---- 2. Compare the un-anchored reference model to its own trace (round-trip ~ 0) ---------
    let self_cmp = compare_vna_traces(&reference_report, &meas);
    r.check(Check::absolute(
        "Import round-trip: reference model vs its own trace RMS S₁₁ error < 0.05 dB",
        1.0,
        if self_cmp.overall_rms_s11_err_db < 0.05 {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "Compare reports overlap in both bands",
        1.0,
        if self_cmp.low_band.has_overlap && self_cmp.high_band.has_overlap {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));

    // ---- 3. Anchor a DETUNED model to the reference trace; compare before/after ---------------
    let mut detuned = reference_spec.clone();
    detuned.low_band_arm_length_mm = 150.0; // vs reference 136.5 mm
    detuned.high_band_arm_length_mm = 56.0; // vs reference 51.2 mm
    detuned.match_series_nh = 0.0;
    detuned.match_shunt_pf = 0.0;
    let anchor = anchor_drone_antenna_to_trace(&detuned, &meas, 8);

    r.check(Check::absolute(
        "Anchor reduces dual-band RMS S₁₁ error (detuned start → anchored)",
        1.0,
        if anchor.after.overall_rms_s11_err_db < anchor.before.overall_rms_s11_err_db {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "Anchored low-band (868/915 MHz) resonance within 12 MHz of measured",
        0.0,
        anchor.after.low_band.resonant_detuning_mhz.abs(),
        "MHz",
        12.0,
    ));
    r.check(Check::absolute(
        "Anchored high-band (2.4 GHz) resonance within 30 MHz of measured",
        0.0,
        anchor.after.high_band.resonant_detuning_mhz.abs(),
        "MHz",
        30.0,
    ));
    r.check(Check::absolute(
        "Anchor extracts measured resonances from the trace (min |Γ| per band)",
        1.0,
        if (anchor.meas_resonant_low_ghz - reference_report.low_band_summary.resonant_freq_ghz)
            .abs()
            < 1e-6
            && (anchor.meas_resonant_high_ghz
                - reference_report.high_band_summary.resonant_freq_ghz)
                .abs()
                < 1e-6
        {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));

    // ---- 4. The .s2p export path also imports (2-port diversity isolation) --------------------
    let s2p = format_touchstone_s2p(&reference_report);
    let meas2 = parse_touchstone_vna(&s2p).expect("import .s2p");
    r.check(Check::absolute(
        "Touchstone .s2p export imports (2-port path)",
        n_expected as f64,
        meas2.len() as f64,
        "pts",
        0.0,
    ));

    r.section(
        "Measurement rig plan (summary)",
        "Full plan in docs/case-studies/T16-deadcat-fpv-drone-gemini-antenna.md (VNA Measurement Rig \
         Plan). Instrument: a hobbyist 2-port VNA covering 800 MHz–2.6 GHz (NanoVNA-H4 / LiteVNA 64, \
         or a scalar analyzer + tracking source for return-loss-only). Calibration: SOLT (short-open-\
         load-thru) at the coax reference plane, then port-extension / fixture de-embed to move the \
         reference plane to the antenna feed. Fixture: SMA edge-launch or u.FL pigtail to the Gemini \
         feed, antenna mounted on a CFRP mock ground plane at the design standoff/elevation, measured \
         in free space (away from hands/bench). Trace format: Touchstone .s1p (1-port S11) for match, \
         .s2p (2-port) for Port1↔Port2 isolation; sweep 800–1000 MHz and 2300–2600 MHz (or wide \
         100–3000 MHz), ≥401 points/band, `# GHz S DB R 50` (MA/RI also parsed). Bands of interest: \
         868.9 MHz (sub-GHz) and 2404.5 / 2482.5 MHz (2.4 GHz ELRS). Ian must provide: the VNA, a \
         SOLT cal kit (or cal standards), SMA/u.FL pigtails + adapters, the antenna under test on its \
         CFRP mock fixture, and a laptop to capture the .s1p/.s2p.",
    );
    r.section(
        "Import → anchor → compare demonstration (SYNTHETIC reference)",
        format!(
            "The reference trace is SYNTHETIC (model-generated from the default build, NOT a \
             measurement). A detuned model (L_900 = 150 mm, L_2400 = 56 mm, no L-match) is anchored to \
             it by trimming the dipole arms onto the measured resonances (f_res ∝ 1/L) and \
             re-synthesising the feed L-network. The anchor reduced the dual-band RMS S₁₁ error from \
             {:.2} dB to {:.2} dB over {} iterations; the anchored resonances land within {:.1} MHz \
             (low) and {:.1} MHz (high) of the reference. The compare half reports return loss, VSWR \
             and impedance at each band target plus RMS S₁₁/Γ error over the overlapping sweep. This \
             proves the import → anchor → compare path end to end; the engine treats a real bench \
             trace identically.\n\n{}",
            anchor.before.overall_rms_s11_err_db,
            anchor.after.overall_rms_s11_err_db,
            anchor.iterations,
            anchor.after.low_band.resonant_detuning_mhz.abs(),
            anchor.after.high_band.resonant_detuning_mhz.abs(),
            compare_table(&anchor.before, &anchor.after),
        ),
    );
    r.section(
        "Gap: real measurement pending VNA hardware",
        "No real antenna trace is shipped or fabricated here. The over-the-air measurement requires \
         the VNA rig above (Ian's hardware). When a real .s1p/.s2p arrives, the same import → anchor → \
         compare flow anchors the model to the measured resonances and quantifies sim-vs-measured \
         agreement across 868.9 MHz and 2404.5/2482.5 MHz; the synthetic reference is then replaced. \
         Remaining software legs (named, bounded): a dedicated .fsm/CLI trace-import verb (the engine \
         is reachable today via the browser workbench and calibrates the spec consumed by .fsm solves), \
         and the new control's pixel-matrix / browser-student-subagent / MCP co-pilot gate passes.",
    );
    r.finish();
}
