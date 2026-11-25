//! V61 Verification Suite: 3D Young–Laplace Capillary Droplet & Rayleigh–Lamb (n = 2)
//! Quadrupole Oscillation (A15). Spherical-exact MLS Monge–Pratt curvature CSF, Akinci
//! pairwise cohesion momentum conservation, and the capillary containment shell 3D P2
//! reachability with the sheet's two literate `@assert` contracts.

use fieldsmith_solve::sph_surface_tension::{solve_free_surface_sph, SphFluidSpec};
use fieldsmith_verify::{example, Check, Report};

/// Emit `docs/verification/V61.md`. Mirrors the A15 literate `@check:` table and the
/// sibling unit test `test_a15_young_laplace_and_rayleigh_lamb_droplet_verification`
/// (crates/fieldsmith-solve/src/sph_surface_tension.rs) as report checks at the stated
/// tolerances, so the "Verified by V61" claim in docs/README.md (A15) points at a
/// shipped report. One-sided engineering targets are 0/1 indicators (the V56 convention).
#[test]
fn v61_report() {
    let mut r = Report::new(
        "V61",
        "3D Young–Laplace Capillary Droplet & Rayleigh–Lamb (n=2) Quadrupole Oscillation",
    );

    let spec = SphFluidSpec::preset_a15_droplet();
    let rep = solve_free_surface_sph(&spec);

    // Regime classifier selects Regime III (capillary MLS-CSF + Akinci cohesion) at Bo = 0.
    r.check(Check::absolute(
        "Regime III capillary_mls_sph auto-selected (Bo = 0, We < 1)",
        1.0,
        if rep.primary_regime_code == "capillary_mls_sph" {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));

    // A15 @check 1: MLS Monge–Pratt mean curvature κ = κ₁ + κ₂ = 2/R₀ (quadric basis is
    // algebraically exact on spheres, so the finite-kernel truncation error vanishes).
    r.check(Check::relative(
        "MLS Monge–Pratt mean curvature κ = 2/R₀ (R₀ = 2 mm)",
        rep.exact_curvature_inv_mm,
        rep.sph_mean_curvature_inv_mm,
        "mm⁻¹",
        0.01,
    ));

    // A15 @check 2: Young–Laplace interior capillary pressure jump Δp = 2γ/R₀.
    r.check(Check::relative(
        "Young–Laplace capillary pressure jump Δp = 2γ/R₀ (γ = 0.0728 N/m)",
        rep.exact_laplace_pressure_pa,
        rep.sph_laplace_pressure_pa,
        "Pa",
        0.015,
    ));

    // A15 @check 3: Rayleigh–Lamb (n = 2) quadrupole period T₂ = 2π/ω₂, ω₂² = 8γ/(ρR₀³).
    r.check(Check::relative(
        "Rayleigh–Lamb (n=2) quadrupole oscillation period T₂",
        rep.exact_rayleigh_period_ms,
        rep.sph_rayleigh_period_ms,
        "ms",
        0.025,
    ));

    // A15 @check 4: Akinci pairwise cohesion is exactly antisymmetric → zero net momentum.
    r.check(Check::absolute(
        "Akinci pairwise cohesion linear momentum drift ‖Σ f_ij‖",
        0.0,
        rep.pairwise_momentum_drift_ns,
        "N·s",
        1e-12,
    ));

    // No Engine Islands reachability: the A15 sheet parses, validates, and its 3D P2
    // capillary containment shell solves with the two literate @assert contracts met.
    let doc = example("analytic/A15-young-laplace-droplet-and-rayleigh-lamb.fsm");
    r.check(Check::absolute(
        "A15 .fsm validation problems",
        0.0,
        doc.validate().len() as f64,
        "problems",
        0.0,
    ));
    let analysis = fieldsmith_core::analyse_full(
        &doc,
        fieldsmith_core::Resolution::Dofs(12_000),
        || 0.0,
        None,
        false,
    )
    .expect("3D P2 structural FEA on the A15 capillary containment shell must succeed");
    let case = &analysis.cases[0];
    r.check(Check::absolute(
        "Capillary containment shell hoop stress σ_vm ≥ 0.5 MPa (@assert)",
        1.0,
        if case.solve.converged && case.max_von_mises >= 0.5 {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "Capillary containment shell displacement |u|_max ≥ 1e-6 mm (@assert)",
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
            "Preset A15 (R₀ = 2 mm, γ = 0.0728 N/m, ρ = 998 kg/m³, μ = 1 mPa·s, Bo = 0) \
             auto-selects Regime III `{}`. MLS Monge–Pratt mean curvature κ = {:.6} mm⁻¹ \
             vs exact 2/R₀ = {:.6} mm⁻¹ ({:.4} %); Young–Laplace jump Δp = {:.4} Pa vs \
             exact {:.4} Pa ({:.4} %); Rayleigh–Lamb n=2 period T₂ = {:.4} ms vs exact \
             {:.4} ms ({:.4} %); Akinci pairwise cohesion momentum drift {:.3e} N·s. \
             The A15 .fsm validates and its thin spherical containment shell solves in \
             the 3D P2 pipeline at 12 k DOF with σ_vm = {:.4} MPa and |u|_max = {:.3e} mm, \
             meeting both literate @assert contracts.",
            rep.primary_regime_code,
            rep.sph_mean_curvature_inv_mm,
            rep.exact_curvature_inv_mm,
            rep.curvature_rel_error_pct,
            rep.sph_laplace_pressure_pa,
            rep.exact_laplace_pressure_pa,
            rep.laplace_pressure_rel_error_pct,
            rep.sph_rayleigh_period_ms,
            rep.exact_rayleigh_period_ms,
            rep.rayleigh_period_rel_error_pct,
            rep.pairwise_momentum_drift_ns,
            case.max_von_mises,
            case.max_displacement,
        ),
    );
    r.section(
        "Limits",
        "The droplet benchmark is the regime-III MLS-CSF + Akinci cohesion SPH surrogate \
         evaluated on the preset particle stencil, not a resolved two-phase Navier–Stokes \
         interface capture; the spherical-exact quadric curvature basis makes κ algebraically \
         exact on a sphere, so the curvature check does not probe general-surface truncation \
         error (A25 / V65 covers the 5-scheme curvature error hierarchy). The Rayleigh–Lamb \
         period uses the inviscid/Prosperetti dispersion relation. The 3D FEA round-trip is a \
         reachability check at 12 k DOF, not a refined stress convergence study; one-sided \
         @assert targets are recorded as 0/1 indicators (the V56 convention).",
    );
    r.finish();
}
