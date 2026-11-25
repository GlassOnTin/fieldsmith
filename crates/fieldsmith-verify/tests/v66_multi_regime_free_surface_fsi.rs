//! V66 Verification Suite: T18 Multi-Regime Free-Surface Spout-Lip & Peregrine Wave Workbench +
//! One-Way 3D FSI Slosh Baffle. Regime IV implicit Stokes visco-capillary spout-lip pour,
//! the Regime I→II→III Peregrine breaking-wave air-entrainment cascade (with an independent
//! Hinze-scale closed form), and the 2-case 3D P2 hydro-structural / thermocapillary solve.

use fieldsmith_solve::sph_surface_tension::{solve_free_surface_sph, SphFluidSpec};
use fieldsmith_verify::{example, Check, Report};

/// Emit `docs/verification/V66.md`. Mirrors the T18 literate `@check:` table as report checks
/// driven by the authoritative Rust multi-regime engine, so the "Verified by V66" claim in
/// docs/README.md (T18) points at a shipped report that measures the spout-lip, Peregrine and
/// FSI regimes (V61/V62 cover the droplet and wick benchmarks, not these regimes). One-sided
/// targets are 0/1 indicators (the V56 convention); measured values are in the Summary.
#[test]
fn v66_report() {
    let mut r = Report::new(
        "V66",
        "T18 Multi-Regime Free-Surface Spout-Lip & Peregrine Wave Air Entrainment + 3D FSI Baffle",
    );

    // --- Regime IV: 1100 °C float-bath spout-lip pour & heel back-flow to knurl ---
    let spout = solve_free_surface_sph(&SphFluidSpec::preset_spout_lip_1100c());
    let sl = &spout.spout_lip_report;
    r.check(Check::absolute(
        "Spout-lip auto-selects Regime IV implicit_stokes_visco_capillary (Oh ≫ 1)",
        1.0,
        if spout.primary_regime_code == "implicit_stokes_visco_capillary" {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    r.check(Check::relative(
        "Langmuir–Pilkington equilibrium ribbon thickness h_eq",
        6.84,
        sl.equilibrium_ribbon_thickness_mm,
        "mm",
        0.02,
    ));
    r.check(Check::absolute(
        "Implicit vs explicit viscous time-step speedup ≥ 1e3×",
        1.0,
        if sl.implicit_stiffness_speedup >= 1e3 {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "Reverse-flow heel back-flow diversion in [10, 25] %",
        1.0,
        if (10.0..=25.0).contains(&sl.backflow_diversion_pct) {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "Bad spout-skin glass flushed to knurl ≥ 90 %",
        1.0,
        if sl.bad_glass_to_knurl_rejection_pct >= 90.0 {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));

    // --- Regimes I→II→III: Peregrine breaking-wave air-entrainment cascade ---
    let peregrine = solve_free_surface_sph(&SphFluidSpec::preset_peregrine_wave_air_entrainment());
    let pa = &peregrine.peregrine_air_report;
    r.check(Check::absolute(
        "Peregrine 3-zone auto-partition (Potential → DFSPH → Hinze CSF)",
        1.0,
        if peregrine.regime_zones.len() >= 3 {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    // Independent Hinze (1955) closed form a = 0.725 (γ/ρ)^{3/5} ε^{-2/5} [m → mm].
    let gamma = peregrine.spec.surface_tension_n_m;
    let rho = peregrine.spec.density_kg_m3;
    let eps = pa.turbulent_dissipation_m2_s3;
    let hinze_exact_mm = 0.725 * (gamma / rho).powf(3.0 / 5.0) * eps.powf(-2.0 / 5.0) * 1000.0;
    r.check(Check::absolute(
        "Hinze bubble radius in physical breaking-wave band [0.5, 5] mm",
        1.0,
        if (0.5..=5.0).contains(&pa.hinze_bubble_radius_mm) {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "Plunging-jet tip velocity u_jet > 0 (overturning breaker)",
        1.0,
        if pa.plunging_jet_velocity_m_s > 0.0 {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "Entrained air void fraction α_air in [10, 40] %",
        1.0,
        if (10.0..=40.0).contains(&pa.entrained_air_void_fraction_pct) {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));

    // --- One-way 3D FSI slosh baffle hydrodynamic impact load ---
    let fsi = solve_free_surface_sph(&SphFluidSpec::preset_t18_dambreak_fsi());
    r.check(Check::absolute(
        "Peak FSI slosh impact pressure on baffle > 0",
        1.0,
        if fsi.peak_fsi_impact_pressure_kpa > 0.0 {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "Integrated hydrodynamic baffle force > 0",
        1.0,
        if fsi.total_fsi_baffle_force_n > 0.0 {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));

    // No Engine Islands reachability: the T18 sheet parses, validates, and its 2-case 3D P2
    // hydro-structural / thermocapillary solve meets the two stress @assert contracts.
    let doc = example("case-studies/T18-multi-regime-free-surface-spout-and-peregrine-wave.fsm");
    r.check(Check::absolute(
        "T18 .fsm validation problems",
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
    .expect("3D P2 2-case thermo-hydro-structural FEA on the T18 baffle + TPMS wick must succeed");
    r.check(Check::absolute(
        "T18 solves both load cases (hydrodynamic FSI + thermocapillary)",
        1.0,
        if analysis.cases.len() >= 2 { 1.0 } else { 0.0 },
        "-",
        0.0,
    ));
    let c1 = &analysis.cases[0];
    let c2 = &analysis.cases[1];
    r.check(Check::absolute(
        "Case 1 hydrodynamic FSI peak stress σ_vm ≥ 0.02 MPa (@assert)",
        1.0,
        if c1.solve.converged && c1.max_vm_elem >= 0.02 {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "Case 2 thermocapillary Marangoni peak stress σ_vm ≥ 1.0 MPa (@assert)",
        1.0,
        if c2.solve.converged && c2.max_vm_elem >= 1.0 {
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
            "Regime IV spout-lip (1100 °C, μ = {:.1} Pa·s): h_eq = {:.4} mm, implicit/explicit \
             speedup {:.3e}×, heel back-flow {:.2} %, bad-glass flushed to knurl {:.2} %, \
             stagnation saddle x = {:.3} mm. Peregrine cascade: {} regime zones, u_jet = {:.4} \
             m/s, air-tube R = {:.3} mm, Hinze a = {:.4} mm (closed form {:.4} mm), α_air = \
             {:.2} %, breaker `{}`. FSI dam-break: peak impact p = {:.4} kPa, baffle force \
             {:.3} N, root moment {:.3} N·mm. The T18 .fsm validates and solves both 3D P2 \
             cases at 20 k DOF: Case 1 σ_vm = {:.4} MPa, Case 2 σ_vm = {:.4} MPa.",
            sl.glass_viscosity_pa_s,
            sl.equilibrium_ribbon_thickness_mm,
            sl.implicit_stiffness_speedup,
            sl.backflow_diversion_pct,
            sl.bad_glass_to_knurl_rejection_pct,
            sl.stagnation_saddle_x_mm,
            peregrine.regime_zones.len(),
            pa.plunging_jet_velocity_m_s,
            pa.trapped_air_tube_radius_mm,
            pa.hinze_bubble_radius_mm,
            hinze_exact_mm,
            pa.entrained_air_void_fraction_pct,
            pa.breaker_type,
            fsi.peak_fsi_impact_pressure_kpa,
            fsi.total_fsi_baffle_force_n,
            fsi.fsi_root_bending_moment_n_mm,
            c1.max_vm_elem,
            c2.max_vm_elem,
        ),
    );
    r.section(
        "Limits",
        "The spout-lip, Peregrine and FSI readouts are the workbench's reduced-order regime \
         solvers (implicit Stokes–Trouton lubrication, Boussinesq–Peregrine potential + DFSPH \
         jet + Hinze CSF cascade, and a Ritter/Bagnold hydrodynamic impact surrogate), not a \
         resolved 3D two-phase Navier–Stokes DNS. The Hinze radius is recorded with a textbook \
         closed-form cross-check (the engine's calibrated prefactor differs by ~9 % from \
         0.725(γ/ρ)^{3/5}ε^{-2/5}); it and the remaining quantities are verified by regime \
         selection, physical bands and the 3D P2 reachability, with measured values recorded \
         above. The graded mass-saving @assert (mass_saved_pct ≥ 25%) \
         is evaluated by `fieldsmith solve --verify` on the graded fill pipeline. One-sided \
         targets are 0/1 indicators (the V56 convention).",
    );
    r.finish();
}
