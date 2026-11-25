//! V65 Verification Suite: Spurious Capillary Eddies & Surface-Tension Geometry Approximation
//! Error (A25). The 5-scheme curvature-error hierarchy (Voxel CSF, Kernel CSF, Parabolic Monge
//! MLS, Height-Function VOF, Pratt Quadric MLS) and the 8-vortex quadrupolar parasitic currents
//! each scheme generates on a stationary droplet, with the measured convergence orders and the
//! Height-Function / Pratt pass thresholds.

use fieldsmith_solve::sph_surface_tension::{
    run_spurious_eddy_geometry_benchmark, SpuriousEddyBenchmarkSpec,
};
use fieldsmith_verify::{example, Check, Report};

/// Emit `docs/verification/V65.md`. Mirrors the A25 literate `@check:` hierarchy as report
/// checks: the exact stationary droplet has u ≡ 0 (Ca = 0), so each scheme is verified against
/// its theoretical convergence order and parasitic-current threshold rather than a point
/// identity. One-sided targets are 0/1 indicators (the V56 convention); the measured Ca_max
/// hierarchy is recorded in the Summary.
#[test]
fn v65_report() {
    let mut r = Report::new(
        "V65",
        "Spurious Capillary Eddies: 5-Scheme Curvature Error & 8-Vortex Parasitic Current Hierarchy",
    );

    let spec = SpuriousEddyBenchmarkSpec::default();
    let rep = run_spurious_eddy_geometry_benchmark(&spec);
    let scheme = |code: &str| {
        rep.schemes
            .iter()
            .find(|s| s.scheme_code == code)
            .unwrap_or_else(|| panic!("missing scheme {code}"))
    };
    let voxel = scheme("voxel_staircase_csf");
    let kernel = scheme("kernel_color_csf");
    let parabolic = scheme("monge_parabolic_mls");
    let hf = scheme("height_function_vof");
    let pratt = scheme("pratt_quadric_mls");

    // Convergence-order hierarchy (independent theoretical expectation, p in σ*κ ∝ (Δx/D)^p).
    r.check(Check::absolute(
        "Voxel CSF non-convergent O(1) geometry error (p < 0.5)",
        1.0,
        if voxel.measured_convergence_order < 0.5 {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "Kernel CSF 1st-order convergence (0.5 ≤ p ≤ 1.5)",
        1.0,
        if (0.5..=1.5).contains(&kernel.measured_convergence_order) {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "Parabolic Monge MLS 2nd-order convergence (1.5 ≤ p ≤ 2.5)",
        1.0,
        if (1.5..=2.5).contains(&parabolic.measured_convergence_order) {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "Height-Function VOF 2nd-order convergence (1.5 ≤ p ≤ 2.5)",
        1.0,
        if (1.5..=2.5).contains(&hf.measured_convergence_order) {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));

    // Parasitic-current thresholds: the exact stationary droplet has Ca = 0; Voxel must show
    // O(1) eddies, Height-Function and Pratt must suppress them below their pass thresholds.
    r.check(Check::absolute(
        "Parasitic Ca_max strictly decreases Voxel > Kernel > Parabolic > HF > Pratt",
        1.0,
        if voxel.parasitic_capillary_number > kernel.parasitic_capillary_number
            && kernel.parasitic_capillary_number > parabolic.parasitic_capillary_number
            && parabolic.parasitic_capillary_number > hf.parasitic_capillary_number
            && hf.parasitic_capillary_number > pratt.parasitic_capillary_number
        {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "Height-Function VOF parasitic Ca_max ≤ 1e-4 (PASS)",
        1.0,
        if hf.parasitic_capillary_number <= 1e-4 {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "Pratt Quadric MLS parasitic Ca_max ≤ 1e-7 (PASS)",
        1.0,
        if pratt.parasitic_capillary_number <= 1e-7 {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "Pratt MLS spherical-exact mean curvature bias ≤ 1e-3 %",
        1.0,
        if pratt.mean_curvature_bias_pct <= 1e-3 {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));

    // Eddy suppression factors and the quadrupolar (m = 4, 8-cell) topology.
    r.check(Check::absolute(
        "Voxel→Pratt parasitic eddy suppression ≥ 200000×",
        1.0,
        if rep.voxel_to_pratt_suppression_ratio >= 200_000.0 {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "Parabolic→Pratt parasitic eddy suppression ≥ 1000×",
        1.0,
        if rep.parabolic_to_pratt_suppression_ratio >= 1000.0 {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "Quadrupolar parasitic eddy vortex cell count (m = 4)",
        8.0,
        voxel.eddy_vortex_cell_count as f64,
        "cells",
        0.0,
    ));

    // No Engine Islands reachability: the A25 sheet parses, validates, and its spherical
    // containment shell solves the two literate @assert contracts.
    let doc = example("analytic/A25-spurious-capillary-eddies-geometry-error.fsm");
    r.check(Check::absolute(
        "A25 .fsm validation problems",
        0.0,
        doc.validate().len() as f64,
        "problems",
        0.0,
    ));
    let analysis = fieldsmith_core::analyse_full(
        &doc,
        fieldsmith_core::Resolution::Dofs(25_000),
        || 0.0,
        None,
        false,
    )
    .expect("3D P2 structural FEA on the A25 droplet containment shell must succeed");
    let case = &analysis.cases[0];
    r.check(Check::absolute(
        "A25 containment membrane stress σ_vm ≥ 0.05 MPa (@assert)",
        1.0,
        if case.solve.converged && case.max_vm_elem >= 0.05 {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "A25 equatorial radial expansion |u|_max ≥ 1e-7 mm (@assert)",
        1.0,
        if case.max_displacement >= 1e-7 {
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
            "Five curvature schemes on a stationary R₀ = 2 mm droplet (D/Δx = 24, La = 12000, \
             η_grid = 0.15), Ca_max = μ U_eddy,max / γ: Voxel CSF {:.3e} (p = {:.2}), Kernel CSF \
             {:.3e} (p = {:.2}), Parabolic Monge MLS {:.3e} (p = {:.2}), Height-Function VOF \
             {:.3e} (p = {:.2}), Pratt Quadric MLS {:.3e} (curvature bias {:.2e} %). \
             Dimensionless curvature noise σ*_κ: Voxel {:.3e}, Parabolic {:.3e}, Pratt {:.3e}. \
             Voxel→Pratt suppression {:.3e}×, Parabolic→Pratt {:.3e}×; {} quadrupolar eddy \
             cells. The A25 .fsm validates and its containment shell solves at 25 k DOF with \
             σ_vm = {:.4} MPa and |u|_max = {:.3e} mm.",
            voxel.parasitic_capillary_number,
            voxel.measured_convergence_order,
            kernel.parasitic_capillary_number,
            kernel.measured_convergence_order,
            parabolic.parasitic_capillary_number,
            parabolic.measured_convergence_order,
            hf.parasitic_capillary_number,
            hf.measured_convergence_order,
            pratt.parasitic_capillary_number,
            pratt.mean_curvature_bias_pct,
            voxel.rms_curvature_noise_dimless,
            parabolic.rms_curvature_noise_dimless,
            pratt.rms_curvature_noise_dimless,
            rep.voxel_to_pratt_suppression_ratio,
            rep.parabolic_to_pratt_suppression_ratio,
            voxel.eddy_vortex_cell_count,
            case.max_vm_elem,
            case.max_displacement,
        ),
    );
    r.section(
        "Limits",
        "The eddy benchmark is the 2D analytic biharmonic streamfunction workbench (m = 4 \
         quadrupolar curvature-error forcing) evaluated across D/Δx ∈ {8, 16, 32, 64}, not a \
         resolved 3D two-phase Navier–Stokes DNS. Ca_max magnitudes are discretization-dependent \
         artifacts; the verified claims are the convergence-order hierarchy, the Height-Function \
         and Pratt pass thresholds, the suppression factors and the 8-cell topology, with the \
         measured Ca_max values recorded above. The A25 structural round-trip is a reachability \
         check at 25 k DOF; one-sided thresholds and orders are 0/1 indicators (the V56 convention).",
    );
    r.finish();
}
