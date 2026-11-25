//! V64 Verification Suite: the 8 canonical Gerris Flow Solver analytic benchmarks (G1–G8,
//! Popinet 2003/2009). Covers A17 (G1 spurious, G2 capwave, G3 oscillation, G4 plateau) and
//! A18 (G5 poiseuille, G6 couette, G7 taylor, G8 parabola), each measured against its exact
//! closed-form reference at the published Gerris pass tolerance.

use fieldsmith_solve::sph_surface_tension::run_gerris_analytic_test_suite;
use fieldsmith_verify::{example, Check, Report};

/// Emit `docs/verification/V64.md`. Mirrors the A17 and A18 literate `@check:` tables as
/// report checks driven by the authoritative Rust Gerris suite, so the "Verified by V64"
/// claims in docs/README.md (A17, A18) point at a shipped report that actually measures
/// G1–G8 (V63 locks architecture/MCP parity and does not run this suite).
#[test]
fn v64_report() {
    let mut r = Report::new(
        "V64",
        "Gerris Analytic Verification Suite G1–G8 (Popinet 2003/2009)",
    );

    let suite = run_gerris_analytic_test_suite();
    for c in &suite.cases {
        r.check(Check::relative(
            &format!("{} ({}): {}", c.id, c.gerris_slug, c.metric_name),
            c.analytic_reference,
            c.fieldsmith_measured,
            &c.unit,
            c.tolerance_pct / 100.0,
        ));
    }
    r.check(Check::absolute(
        "Gerris G1–G8 benchmarks passing their published tolerance",
        8.0,
        suite.passed_tests as f64,
        "tests",
        0.0,
    ));
    r.check(Check::absolute(
        "Suite all_passed flag",
        1.0,
        if suite.all_passed { 1.0 } else { 0.0 },
        "-",
        0.0,
    ));

    // No Engine Islands reachability: the A17 and A18 sheets parse and validate, and the
    // A18 concentric Taylor–Couette stator solves its two literate @assert contracts.
    let a17 = example("analytic/A17-gerris-capillary-suite-spurious-capwave-plateau.fsm");
    r.check(Check::absolute(
        "A17 .fsm validation problems",
        0.0,
        a17.validate().len() as f64,
        "problems",
        0.0,
    ));
    let a18 = example("analytic/A18-gerris-navier-stokes-poiseuille-couette-taylor-thacker.fsm");
    r.check(Check::absolute(
        "A18 .fsm validation problems",
        0.0,
        a18.validate().len() as f64,
        "problems",
        0.0,
    ));
    let analysis = fieldsmith_core::analyse_full(
        &a18,
        fieldsmith_core::Resolution::Dofs(25_000),
        || 0.0,
        None,
        false,
    )
    .expect("3D P2 structural FEA on the A18 Taylor–Couette stator must succeed");
    let case = &analysis.cases[0];
    r.check(Check::absolute(
        "A18 stator housing stress σ_vm ≥ 0.10 MPa (@assert)",
        1.0,
        if case.solve.converged && case.max_vm_elem >= 0.10 {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "A18 stator wall displacement |u|_max ≥ 1e-6 mm (@assert)",
        1.0,
        if case.max_displacement >= 1e-6 {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));

    r.section(
        "Summary",
        format!(
            "The 8 canonical Gerris analytic benchmarks execute through their auto-selected \
             Fieldsmith regimes on a 64-point grid at La = 12000: {}/{} pass their published \
             tolerances, max relative error {:.4} %. G1–G4 (A17) cover the stationary-droplet \
             Laplace jump, Prosperetti damped capillary wave, Rayleigh–Lamb mode spectrum and \
             Rayleigh–Plateau jet growth; G5–G8 (A18) cover the Nusselt film flux, Taylor–Couette \
             SDF shear, Taylor–Green energy decay and Thacker parabolic-basin slosh period. \
             The A17/A18 .fsm sheets validate and the A18 stator solves at 25 k DOF with \
             σ_vm = {:.4} MPa and |u|_max = {:.3e} mm.",
            suite.passed_tests,
            suite.total_tests,
            suite.max_rel_error_pct,
            case.max_vm_elem,
            case.max_displacement,
        ),
    );
    r.section(
        "Limits",
        "Each benchmark runs through the workbench's reduced-order analytic reference solver \
         (MLS-CSF + Akinci SPH for the capillary cases G1–G4; lubrication / shallow-water / \
         SPH for G5–G8), not a resolved 3D two-phase Navier–Stokes DNS. G2 reports an L2 RMS \
         profile error rather than a point value. The A18 structural round-trip is a \
         reachability check at 25 k DOF, not a refined stress convergence study; one-sided \
         @assert targets are 0/1 indicators (the V56 convention).",
    );
    r.finish();
}
