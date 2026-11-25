//! V71 Verification Suite: CLI solve-time coupled projection bridge. `fieldsmith solve
//! <coupled.fsm>` (via `analyse` → `analyse_full` → `resolve_coupled_doc`) now projects the pack
//! state onto continuous spatial BCs, seeding the design point from the document's `let`s so each
//! static design point is preserved (e.g. T9 orifice_r 3.2 vs builder nominal 2.6). Guards that
//! plain and declarative `system`-block docs are byte-unchanged (Pillar II item 1, No Engine Islands).

use fieldsmith_core::declarative_system::resolve_coupled_doc;
use fieldsmith_doc::{fsm, Document};
use fieldsmith_verify::{Check, Report};
use std::borrow::Cow;
use std::path::PathBuf;

fn read_example(rel: &str) -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples")
        .join(rel);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("read {}: {e}", p.display()))
}

fn let_val(doc: &Document, name: &str) -> f64 {
    doc.lets
        .iter()
        .find(|l| l.name == name)
        .map(|l| l.value)
        .unwrap_or(f64::NAN)
}

fn temp_expr(doc: &Document, id: &str) -> String {
    doc.temperatures
        .iter()
        .find(|t| t.id == id)
        .and_then(|t| t.expr.clone())
        .unwrap_or_default()
}

fn flux_expr(doc: &Document, id: &str) -> String {
    doc.heat_fluxes
        .iter()
        .find(|t| t.id == id)
        .and_then(|t| t.expr.clone())
        .unwrap_or_default()
}

/// Resolve a pack's static doc through the bridge, assert it projects to an owned doc, and that
/// each listed static design-input `let` is preserved (the seeding held the design point).
fn check_pack(r: &mut Report, rel: &str, label: &str, expected: &[(&str, f64)]) -> Document {
    let raw = read_example(rel);
    let doc = fsm::parse(&raw).unwrap_or_else(|e| panic!("{label} parse: {e}"));
    let res =
        resolve_coupled_doc(&doc).unwrap_or_else(|e| panic!("{label} resolve_coupled_doc: {e}"));
    r.check(Check::absolute(
        &format!("{label} coupled doc projects to an owned twin"),
        1.0,
        if matches!(res, Cow::Owned(_)) {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    for (name, val) in expected {
        r.check(Check::relative(
            &format!("{label} static design let {name} preserved"),
            *val,
            let_val(&res, name),
            "-",
            1e-3,
        ));
    }
    res.into_owned()
}

/// Emit `docs/verification/V71.md`. One-sided targets are 0/1 indicators (the V56 convention).
#[test]
fn v71_report() {
    let mut r = Report::new(
        "V71",
        "CLI Solve-Time Coupled Projection Bridge: Design-Point Preservation & Byte-Unchanged Guards",
    );

    // Guard 1: a plain doc (no `coupled`, no `system`) is returned borrowed and prints identically.
    let plain = "fieldsmith 1\nname \"plain probe\"\nmaterial ti64\nbox b size=(10, 10, 10) at=(0, 0, 5)\nregion base = b.bottom\nregion top = b.top\nsupport fix base fixed=xyz\nload p top pressure=1.0\nsolve\n";
    let pdoc = fsm::parse(plain).expect("plain parse");
    let pres = resolve_coupled_doc(&pdoc).expect("plain resolve");
    r.check(Check::absolute(
        "Plain doc returned borrowed (no projection)",
        1.0,
        if matches!(pres, Cow::Borrowed(_)) {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "Plain doc .fsm print byte-unchanged",
        1.0,
        if fsm::print(&pres) == fsm::print(&pdoc) {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));

    // Guard 2: a declarative `system`-block doc (A23) is returned borrowed (declarative pre-pass owns it).
    let a23 = fsm::parse(&read_example(
        "analytic/A23-sdf-venturi-section-and-coupled-1d-flow.fsm",
    ))
    .expect("A23 parse");
    let ares = resolve_coupled_doc(&a23).expect("A23 resolve");
    r.check(Check::absolute(
        "Declarative system-block doc returned borrowed (no double projection)",
        1.0,
        if matches!(ares, Cow::Borrowed(_)) {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "Declarative doc .fsm print byte-unchanged",
        1.0,
        if fsm::print(&ares) == fsm::print(&a23) {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));

    // Every pack's static design point is preserved by the let→design seeding.
    let t9 = check_pack(
        &mut r,
        "case-studies/T9-swirl-atomiser-low-nox-combustor.fsm",
        "T9",
        &[
            ("orifice_r", 3.2),
            ("swirl_slot_r", 2.4),
            ("swirl_offset", 5.5),
        ],
    );
    let t17 = check_pack(
        &mut r,
        "case-studies/T17-regenerative-rocket-nozzle.fsm",
        "T17",
        &[
            ("throat_ch_mm", 1.55),
            ("liner_wall_mm", 0.95),
            ("tbc_um", 145.0),
            ("coolant_mdot_kg_s", 0.38),
        ],
    );
    let t8 = check_pack(
        &mut r,
        "case-studies/T8-float-bath-cvd-coater.fsm",
        "T8",
        &[
            ("h_sill", 65.0),
            ("q_beam", 34.0),
            ("p_h2", 4.2),
            ("i_motor", 260.0),
        ],
    );
    let _t13 = check_pack(
        &mut r,
        "case-studies/T13-solar-parabolic-candle-igniter.fsm",
        "T13",
        &[
            ("d_lens", 65.0),
            ("f_lens", 60.0),
            ("i_solar", 1000.0),
            ("wick_len", 7.5),
        ],
    );
    let _t14 = check_pack(
        &mut r,
        "tutorials/T14-fastener-torque-weibull-preload.fsm",
        "T14",
        &[
            ("torque_nm", 1.38),
            ("screw_d", 4.0),
            ("screw_pitch", 0.70),
            ("eng_len", 8.0),
        ],
    );
    let _t16 = check_pack(
        &mut r,
        "case-studies/T16-deadcat-fpv-drone-gemini-antenna.fsm",
        "T16",
        &[
            ("gemini_l900_mm", 135.70),
            ("gemini_l2400_mm", 50.80),
            ("gemini_skew_deg", 88.0),
        ],
    );

    // The three state-projection packs carry continuous spatial BCs after the bridge.
    r.check(Check::absolute(
        "T9 flame_zone temp_fn is continuous lerp(z, …)",
        1.0,
        if temp_expr(&t9, "flame_zone").starts_with("lerp(z,") {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "T17 chamber_q q_fn is continuous lerp(z, …)",
        1.0,
        if flux_expr(&t17, "chamber_q").starts_with("lerp(z,") {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "T8 spout_hot temp_fn is continuous lerp(y, …)",
        1.0,
        if temp_expr(&t8, "spout_hot").starts_with("lerp(y,") {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));

    // The CLI path itself: `analyse` (used by `fieldsmith solve`) fires the bridge and solves the
    // projected continuous BCs on the static T9 doc (which carries `coupled …`).
    let t9_static = fsm::parse(&read_example(
        "case-studies/T9-swirl-atomiser-low-nox-combustor.fsm",
    ))
    .expect("T9 parse");
    let a = fieldsmith_core::analyse(
        &t9_static,
        fieldsmith_core::Resolution::Dofs(12_000),
        || 0.0,
    )
    .expect("CLI analyse(T9 static) must solve via the projection bridge");
    let vm = a.cases[0].max_von_mises;
    r.check(Check::absolute(
        "CLI analyse(T9 static) converges with finite positive stress via the bridge",
        1.0,
        if vm > 0.0 && vm.is_finite() { 1.0 } else { 0.0 },
        "-",
        0.0,
    ));

    r.section(
        "Summary",
        format!(
            "resolve_coupled_doc fires only for `coupled && !system_block` docs: plain and \
             declarative (A23) docs are returned borrowed and print byte-identically. All six packs \
             project to an owned 3D twin with their static design point preserved by pack-specific \
             let→design seeding — T9 orifice_r=3.2 (vs nominal 2.6), swirl_slot_r=2.4, swirl_offset=5.5; \
             T17 throat_ch_mm=1.55, liner_wall_mm=0.95, tbc_um=145, coolant_mdot=0.38; T8 h_sill=65, \
             q_beam=34; T13 d_lens=65, f_lens=60, i_solar=1000; T14 torque_nm=1.38; T16 \
             gemini_l900=135.70, gemini_l2400=50.80, skew=88. The state-projection packs carry \
             continuous lerp BCs (T9 temp_fn z, T17 q_fn z, T8 temp_fn y). `fieldsmith solve` \
             (analyse → analyse_full → resolve_coupled_doc) on static T9 converges with \
             σ_vm = {:.4} MPa via the bridge.",
            vm,
        ),
    );
    r.section(
        "Limits",
        "The bridge replaces the static doc with the pack's projected twin (mirroring MCP \
             solve_coupled_system sync_cad), seeding design levers from matching doc lets; lets with \
             no design-parameter alias keep their nominal (the static design point matches nominal \
             for those). Derived lets (e.g. candle lens_z, fixings boss_r) are recomputed by the \
             builder from the seeded design vector. The projection is one-way 1D/2D→3D re-evaluated \
             per solve, not a converged 3D↔1D fixed point. The CLI convergence check is at 12 k DOF. \
             One-sided targets are 0/1 indicators (the V56 convention).",
    );
    r.finish();
}
