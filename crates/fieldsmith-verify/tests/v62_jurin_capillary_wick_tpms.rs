//! V62 Verification Suite: 3D Graded TPMS Gyroid Capillary Wick + 1D Jurin & Lucas–Washburn
//! Wicking (A16). Young–Dupré contact angle, Jurin equilibrium rise h = 2γ cos θ_e / (ρ g r_eff),
//! TPMS hydraulic pore radius r_eff = 2ε / S_v, and the hydrophilic/hydrophobic sign inversion.

use fieldsmith_solve::sph_surface_tension::{solve_free_surface_sph, SphFluidSpec};
use fieldsmith_verify::{example, Check, Report};

/// Emit `docs/verification/V62.md`. Mirrors the A16 literate `@check:` table and the sibling
/// unit test `test_a16_jurin_capillary_rise_and_tpms_gyroid_wetting` as report checks at the
/// stated tolerances, so the "Verified by V62" claim in docs/README.md (A16) points at a
/// shipped report. One-sided engineering targets are 0/1 indicators (the V56 convention).
#[test]
fn v62_report() {
    let mut r = Report::new(
        "V62",
        "Jurin Capillary Rise, Lucas–Washburn Wicking & TPMS Gyroid Hydraulic Radius",
    );

    // Hydrophilic preset (θ_e = 25°, gyroid L = 3.5 mm, ρ_s = 0.32, bore r = 0.80 mm).
    let spec = SphFluidSpec::preset_a16_capillary_tpms();
    let rep = solve_free_surface_sph(&spec);

    // A16 @check 1: TPMS Gyroid hydraulic pore radius, independent closed form. The void
    // fraction ε = 1 − ρ_s = 0.68 (ρ_s = 0.32 solid), S_v = (3.091/L)√(4ε(1−ε)),
    // r_TPMS = 2ε/S_v, combined with the bore r_bore = 0.80 mm in parallel.
    let porosity = 0.68_f64;
    let s_v = (3.091 / 3.5) * (4.0 * porosity * (1.0 - porosity)).sqrt();
    let r_tpms = 2.0 * porosity / s_v;
    let r_eff_exact = 1.0 / (1.0 / r_tpms + 1.0 / (4.0 * 0.80));
    r.check(Check::relative(
        "TPMS Gyroid hydraulic pore radius r_eff = (1/r_TPMS + 1/(4r_bore))⁻¹",
        r_eff_exact,
        rep.effective_pore_radius_mm,
        "mm",
        1e-6,
    ));

    // A16 @check 2: Jurin equilibrium capillary rise h = 2γ cos θ_e / (ρ g r_eff), θ_e = 25°.
    r.check(Check::relative(
        "Jurin equilibrium capillary rise h_Jurin (θ_e = 25°, γ = 0.0728 N/m)",
        rep.exact_jurin_rise_mm,
        rep.sph_capillary_rise_mm,
        "mm",
        0.015,
    ));

    // A16 @check 3: hydrophilic (25°) rise vs hydrophobic (125°) depression sign inversion.
    let mut spec_phobic = SphFluidSpec::preset_a16_capillary_tpms();
    spec_phobic.contact_angle_deg = 125.0;
    let rep_phobic = solve_free_surface_sph(&spec_phobic);
    let h_philic = rep.sph_capillary_rise_mm;
    let h_phobic = rep_phobic.sph_capillary_rise_mm;
    r.check(Check::absolute(
        "Hydrophilic rise (+) / hydrophobic depression (−) sign inversion",
        1.0,
        if h_philic > 0.0 && h_phobic < 0.0 {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    r.check(Check::relative(
        "Hydrophobic (θ_e = 125°) capillary depression vs exact Jurin",
        rep_phobic.exact_jurin_rise_mm,
        h_phobic,
        "mm",
        0.015,
    ));
    let cos_ratio = 25.0_f64.to_radians().cos() / 125.0_f64.to_radians().cos();
    r.check(Check::relative(
        "Rise ratio h(25°)/h(125°) = cos 25° / cos 125°",
        cos_ratio,
        h_philic / h_phobic,
        "-",
        0.02,
    ));

    // No Engine Islands reachability: the A16 sheet parses, validates, and its graded TPMS
    // wick column solves with the structural @assert contract (σ_vm ≥ 0.05 MPa) met.
    let doc = example("analytic/A16-jurin-capillary-rise-and-tpms-gyroid-wick.fsm");
    r.check(Check::absolute(
        "A16 .fsm validation problems",
        0.0,
        doc.validate().len() as f64,
        "problems",
        0.0,
    ));
    let analysis = fieldsmith_core::analyse_full(
        &doc,
        fieldsmith_core::Resolution::Dofs(20_000),
        || 0.0,
        None,
        false,
    )
    .expect("3D P2 structural + graded TPMS FEA on the A16 capillary wick column must succeed");
    let case = &analysis.cases[0];
    r.check(Check::absolute(
        "Capillary wick housing stress σ_vm ≥ 0.05 MPa (@assert)",
        1.0,
        if case.solve.converged && case.max_vm_elem >= 0.05 {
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
            "Preset A16 (gyroid L = 3.5 mm, ρ_s = 0.32, bore r = 0.80 mm, γ = 0.0728 N/m, \
             ρ = 998 kg/m³, g = 9.80665 m/s²) gives hydraulic pore radius r_eff = {:.6} mm \
             vs independent closed form {:.6} mm. Hydrophilic θ_e = 25°: Jurin rise h = {:.4} mm vs \
             exact {:.4} mm ({:.4} %). Hydrophobic θ_e = 125°: depression h = {:.4} mm vs \
             exact {:.4} mm; rise ratio h(25°)/h(125°) = {:.5} vs cos 25°/cos 125° = {:.5}. \
             The A16 .fsm validates and its graded TPMS Gyroid wick column solves in the 3D \
             P2 pipeline at 20 k DOF with σ_vm = {:.4} MPa, meeting the structural @assert.",
            rep.effective_pore_radius_mm, r_eff_exact,
            rep.sph_capillary_rise_mm, rep.exact_jurin_rise_mm, rep.jurin_rise_rel_error_pct,
            h_phobic, rep_phobic.exact_jurin_rise_mm,
            h_philic / h_phobic, cos_ratio,
            case.max_vm_elem,
        ),
    );
    r.section(
        "Limits",
        "The capillary benchmark is the regime-III MLS-CSF + Akinci cohesion SPH surrogate on \
         the preset stencil with an analytic TPMS hydraulic radius, not a pore-resolved \
         two-phase wicking front; the Lucas–Washburn transient z(t) is the workbench ODE \
         reference, while this report checks the Jurin equilibrium limit and the contact-angle \
         sign inversion. The structural reachability is at 20 k DOF, not a refined convergence \
         study. The graded mass-saving @assert (mass_saved_pct ≥ 20%) is evaluated by \
         `fieldsmith solve --verify` on the graded fill pipeline (and locked by V63's @mcp \
         pass); V62 re-measures the analytic capillary benchmark and the structural contract. \
         One-sided targets are 0/1 indicators (the V56 convention).",
    );
    r.finish();
}
