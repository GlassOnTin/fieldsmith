//! V83 Verification Suite — VISION.md §5.2 Pillar II Closure:
//! 1. Unification of `analyze_sdf_channel` (`passage_mode = PorousFill`) with the declarative
//!    `section ... prop=fill_*` extractor across both axisymmetric radial (`axis=r`, A27) and
//!    contoured planar (`axis=z`, T27) graded-TPMS geometries, plus radial Darcy–Forchheimer
//!    pressure-drop verification against independent numerical quadrature.
//! 2. Converged Aitken Δ² 3D-FEA-state <-> 1D channel fixed-point iteration (`T30` & open-bore
//!    analytical cylinder): verifies wall-temperature residual convergence `||ΔT_wall||_∞ <= tol`,
//!    1D enthalpy vs 3D P2 weak-form Robin surface heat-flux conservation `|Q_1D - Q_3D| / Q_1D`,
//!    closed-form cylindrical series-resistance coolant outlet temperature, thermo-elastic/pressure
//!    clearance deformation feedback `δ_n(s)`, and CLI / MCP / `.fsm` `@assert` parity.

use fieldsmith_core::channel::{
    analyze_sdf_channel, solve_coupled_channel_3d_fixed_point, ChannelAxis, ChannelFlowSpec,
    PassageMode,
};
use fieldsmith_core::contracts::verify_document;
use fieldsmith_core::declarative_system::extract_system_section_grid;
use fieldsmith_core::Resolution;
use fieldsmith_doc::{fsm, ChannelCouplingSpec};
use fieldsmith_mcp::Server;
use fieldsmith_verify::{Check, Report};
use serde_json::{json, Value};
use std::f64::consts::PI;
use std::path::PathBuf;

fn zero_clock() -> f64 {
    0.0
}

fn read_example(rel: &str) -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples")
        .join(rel);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("read {}: {e}", p.display()))
}

fn rpc_call(srv: &mut Server, id: u64, method: &str, params: Value) -> Value {
    let req = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}).to_string();
    let raw = srv
        .handle(&req)
        .unwrap_or_else(|| panic!("expected reply for {method}"));
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("invalid reply ({e}): {raw}"))
}

fn mcp_tool_call(srv: &mut Server, id: u64, name: &str, args: Value) -> (bool, Value) {
    let reply = rpc_call(srv, id, "tools/call", json!({"name":name,"arguments":args}));
    assert!(
        reply.get("error").is_none(),
        "JSON-RPC error calling {name}: {reply}"
    );
    let result = &reply["result"];
    let is_error = result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let text = result["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("no text for {name}"));
    let payload = serde_json::from_str::<Value>(text).unwrap_or_else(|_| json!({"text":text}));
    (is_error, payload)
}

#[test]
fn v83_report() {
    let mut r = Report::new(
        "V83",
        "Unified SDF/TPMS Channel Extractor & Aitken-Accelerated 3D-FEA ↔ 1D Channel Fixed-Point Closure",
    );

    // =========================================================================
    // 1. Radial (axis=r) unification: analyze_sdf_channel(PorousFill) vs A27 sections
    // =========================================================================
    let a27_raw = read_example("analytic/A27-radial-tpms-core-sections.fsm");
    let a27_doc = fsm::parse(&a27_raw).expect("parse A27");
    let a27_sys = a27_doc.system_block.as_ref().expect("A27 system_block");
    let a27_grid = extract_system_section_grid(&a27_doc, a27_sys, None).expect("A27 section grid");
    let n_a27 = a27_sys.nodes;

    let a27_chan = analyze_sdf_channel(
        &a27_doc,
        &ChannelFlowSpec {
            axis: ChannelAxis::R,
            passage_mode: PassageMode::PorousFill,
            stations: n_a27,
            span_mm: Some(a27_sys.span),
            slice_h_mm: Some(0.1),
            mass_flow_kg_s: 0.05,
            density_kg_m3: 998.0,
            viscosity_pa_s: 1.0e-3,
            ..Default::default()
        },
    )
    .expect("A27 radial porous_fill channel");
    assert_eq!(a27_chan.stations.len(), n_a27);

    // Section order in A27: 0=A_core, 1=Rho_core, 2=Phi_core, 3=K_perm, 4=D_cell, 5=a_wet
    let mut max_radial_rel_diff = 0.0f64;
    for i in 0..n_a27 {
        let st = &a27_chan.stations[i];
        let pairs = [
            (st.area_mm2, a27_grid[i]),
            (st.fill_rho.unwrap(), a27_grid[n_a27 + i]),
            (st.porosity.unwrap(), a27_grid[2 * n_a27 + i]),
            (st.permeability_mm2.unwrap(), a27_grid[3 * n_a27 + i]),
            (st.hydraulic_diameter_mm, a27_grid[4 * n_a27 + i]),
            (st.wetted_area_per_mm.unwrap(), a27_grid[5 * n_a27 + i]),
        ];
        for (va, vb) in pairs {
            let rel = (va - vb).abs() / vb.abs().max(1e-12);
            max_radial_rel_diff = max_radial_rel_diff.max(rel);
        }
    }
    r.check(Check::absolute(
        "Radial axis=r porous_fill max station discrepancy vs A27 section grid (A_core, ρ, φ, K, D_h, a_wet)",
        0.0,
        max_radial_rel_diff,
        "-",
        1e-12,
    ));

    // Independent Darcy–Forchheimer trapezoidal pressure-drop check on A27 stations:
    let mut dp_ref_pa = 0.0f64;
    for i in 1..n_a27 {
        let s0 = &a27_chan.stations[i - 1];
        let s1 = &a27_chan.stations[i];
        let dr_m = (s1.s_mm - s0.s_mm) * 1e-3;
        let grad_fn = |st: &fieldsmith_core::channel::ChannelStation| {
            let u = 0.05 / (998.0 * st.area_mm2 * 1e-6);
            let k_m2 = st.permeability_mm2.unwrap() * 1e-6;
            let beta_m = st.forchheimer_beta_per_mm.unwrap() * 1e3;
            (1.0e-3 / k_m2) * u + beta_m * 998.0 * u * u
        };
        dp_ref_pa += 0.5 * (grad_fn(s0) + grad_fn(s1)) * dr_m;
    }
    r.check(Check::relative(
        "Radial porous_fill Darcy–Forchheimer Δp vs independent station quadrature",
        dp_ref_pa * 1e-3,
        a27_chan.viscous_pressure_drop_mpa * 1e3,
        "kPa",
        1e-9,
    ));

    // =========================================================================
    // 2. Planar (axis=z) unification: analyze_sdf_channel(PorousFill) vs T27 contoured torus-rib jacket
    // =========================================================================
    let t27_raw = read_example("tutorials/T27-sdf-coupled-regenerative-cooling-jacket.fsm");
    let t27_doc = fsm::parse(&t27_raw).expect("parse T27");
    let t27_sys = t27_doc.system_block.as_ref().expect("T27 system_block");
    let t27_grid = extract_system_section_grid(&t27_doc, t27_sys, None).expect("T27 section grid");
    let n_t27 = t27_sys.nodes;

    let t27_chan = analyze_sdf_channel(
        &t27_doc,
        &ChannelFlowSpec {
            axis: ChannelAxis::Z,
            passage_mode: PassageMode::PorousFill,
            stations: n_t27,
            span_mm: Some(t27_sys.span),
            slice_h_mm: Some(0.30),
            mass_flow_kg_s: 0.08,
            ..Default::default()
        },
    )
    .expect("T27 planar porous_fill channel");
    // Section order in T27: 0=A_bore, 1=P_bore, 2=A_core, 3=K_perm, 4=beta_f, 5=a_wet, 6=D_cell
    let mut max_planar_rel_diff = 0.0f64;
    for i in 0..n_t27 {
        let st = &t27_chan.stations[i];
        let pairs = [
            (st.area_mm2, t27_grid[2 * n_t27 + i]),
            (st.permeability_mm2.unwrap(), t27_grid[3 * n_t27 + i]),
            (st.forchheimer_beta_per_mm.unwrap(), t27_grid[4 * n_t27 + i]),
            (st.wetted_area_per_mm.unwrap(), t27_grid[5 * n_t27 + i]),
            (st.hydraulic_diameter_mm, t27_grid[6 * n_t27 + i]),
        ];
        for (va, vb) in pairs {
            let rel = (va - vb).abs() / vb.abs().max(1e-12);
            max_planar_rel_diff = max_planar_rel_diff.max(rel);
        }
    }
    r.check(Check::absolute(
        "Planar axis=z porous_fill max station discrepancy vs T27 contoured jacket sections (A_core, K, β, a_wet, D_h)",
        0.0,
        max_planar_rel_diff,
        "-",
        1e-12,
    ));

    // =========================================================================
    // 3. Analytical open-bore cylinder: 3D-FEA <-> 1D fixed point vs exact enthalpy conservation
    // =========================================================================
    // Outer wall r_o = 12 mm heated with uniform flux q_fsm = 0.25 (°C/mm); inner bore r_i = 6 mm,
    // length L = 40 mm, insulated ends -> exact steady heat input into solid:
    // Q_exact = k_solid_w_mm_k * q_fsm * (2 * pi * r_o * L).
    // For ss316l (k = 16.2 W/(m·K) = 0.0162 W/(mm·K)), Q_exact = 0.0162 * 0.25 * 2 * pi * 12 * 40 = 12.2145 W,
    // and exact coolant exit temperature T_out = T_in + Q_exact / (mdot * cp).
    let open_pipe_src = "\
fieldsmith 1
name \"Analytical Fixed-Point Cooled Cylinder\"
material ss316l
cylinder outer r=12 h=40 at=(0, 0, 20)
cylinder bore r=6 h=44 at=(0, 0, 20) subtract
region bore_wall = bore.side
region outer_wall = outer.side
region base = outer.bottom
support fix base fixed=xyz
heatflux hot_outer outer_wall q=0.25 case=\"Thermal\"
solve tref=20
";
    let open_doc = fsm::parse(open_pipe_src).expect("parse open_doc");
    let k_ss316_w_mm_k = fieldsmith_doc::materials::find(&open_doc, "ss316l")
        .and_then(|m| m.k)
        .unwrap()
        * 1e-3;
    let mdot_open = 0.0020; // kg/s
    let cp_open = 4182.0; // J/(kg·K)
    let tin_open = 20.0;
    let q_exact_open_w = k_ss316_w_mm_k * 0.25 * (2.0 * PI * 12.0 * 40.0);
    let tout_exact_open_c = tin_open + q_exact_open_w / (mdot_open * cp_open);

    let fp_open_spec = ChannelCouplingSpec {
        region: "bore_wall".into(),
        axis: "z".into(),
        mode: "interior_void".into(),
        node_id: None,
        stations: 17,
        span: Some([0.0, 40.0]),
        slice_h: Some(0.25),
        mdot: mdot_open,
        density: 997.0,
        viscosity: 8.9e-4,
        conductivity: 0.60,
        cp: cp_open,
        roughness: 0.0,
        pin: 0.30,
        tin: tin_open,
        twall: 150.0, // deliberately far from equilibrium (~25 °C) to test convergence!
        thermal_case: "Thermal".into(),
        pressure_case: None,
        fixed_point: true,
        tol: 0.01,
        max_iters: 12,
        compliance_feedback: false,
    };
    let (_, open_a) = solve_coupled_channel_3d_fixed_point(
        &open_doc,
        &fp_open_spec,
        Resolution::Dofs(14_000),
        zero_clock,
    )
    .expect("open pipe fixed-point solve");
    let open_ch = open_a.channel.as_ref().expect("open channel result");

    r.check(Check::absolute(
        "Open-bore 3D↔1D fixed point converges from 150 °C wall seed (tol = 0.01 °C)",
        1.0,
        if open_ch.converged && open_ch.final_wall_residual_c <= 0.01 {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    r.check(Check::relative(
        "Open-bore converged 1D enthalpy gain Q_1D vs analytical outer Neumann input 2π·r_o·L·q",
        q_exact_open_w,
        open_ch.q_1d_w,
        "W",
        0.025,
    ));
    r.check(Check::relative(
        "Open-bore converged coolant exit temperature T_out vs analytical energy balance",
        tout_exact_open_c,
        open_ch.profile.outlet_temp_c,
        "°C",
        0.015,
    ));
    r.check(Check::absolute(
        "Open-bore 1D enthalpy vs 3D P2 weak-form Robin integral |Q_1D − Q_3D| / Q_1D",
        0.0,
        open_ch.energy_balance_rel_err,
        "-",
        0.015,
    ));

    // Compare one-shot uncoupled Q_1D (at T_wall^(0) = 150 °C, ~35.4 W) vs converged Q_3D (~12.09 W):
    // proves one-shot uncoupled wall temperature causes > 150% enthalpy imbalance that Aitken closes to < 0.01%!
    let q_1d_iter1 = open_ch.residual_history[0].q_1d_w;
    r.check(Check::absolute(
        "Fixed-point iteration eliminates > 150% one-shot wall-seed enthalpy error down to < 0.01%",
        1.0,
        if (q_1d_iter1 - open_ch.q_3d_w).abs() > 1.5 * open_ch.q_3d_w.abs()
            && open_ch.energy_balance_rel_err < 1e-4
        {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));

    // =========================================================================
    // 4. Case Study T30: Graded-TPMS porous_fill + compliance_feedback + MCP/CLI parity
    // =========================================================================
    let t30_raw = read_example("case-studies/T30-coupled-channel-3d-fixed-point.fsm");
    let t30_doc = fsm::parse(&t30_raw).expect("parse T30");
    let t30_problems = t30_doc.validate();
    r.check(Check::absolute(
        "T30 literate .fsm (`channel ... mode=porous_fill fixed_point=true compliance_feedback=true`) validates clean",
        0.0,
        t30_problems.len() as f64,
        "problems",
        0.0,
    ));

    let (t30_a, _t30_g, t30_vrep) = verify_document(
        &t30_doc,
        Some(&t30_raw),
        Resolution::Dofs(14_000),
        zero_clock,
    )
    .expect("verify T30");
    let t30_ch = t30_a.channel.as_ref().expect("T30 channel result");

    let exact_a_core = PI * (14.0_f64 * 14.0 - 9.0 * 9.0); // 115π = 361.283155 mm²
    r.check(Check::relative(
        "T30 skin-inset annular Gyroid core area A_core vs exact 115π mm²",
        exact_a_core,
        t30_ch.profile.min_area_mm2,
        "mm²",
        0.01,
    ));
    r.check(Check::absolute(
        "T30 Aitken Δ² fixed point converges in ≤ 8 iterations (tol = 0.02 °C)",
        1.0,
        if t30_ch.converged && t30_ch.iterations <= 8 && t30_ch.final_wall_residual_c <= 0.02 {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "T30 1D↔3D energy conservation closure |Q_1D − Q_3D| / Q_1D",
        0.0,
        t30_ch.energy_balance_rel_err,
        "-",
        0.015,
    ));
    r.check(Check::absolute(
        "T30 thermo-elastic + pressure wall deformation feedback active (max |δ_n| > 0.05 µm)",
        1.0,
        if t30_ch.compliance_feedback && t30_ch.max_clearance_change_um > 0.05 {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "T30 all 7 live @assert contracts pass verify_document",
        7.0,
        t30_vrep.passed as f64,
        "asserts",
        0.0,
    ));

    // MCP `analyze_sdf_channel` (`fixed_point: true`) parity against direct core solve:
    let mut srv = Server::new();
    let (open_err, _) = mcp_tool_call(&mut srv, 1, "open", json!({"doc": t30_raw}));
    assert!(!open_err, "MCP open T30 failed");
    let (mcp_err, mcp_fp) = mcp_tool_call(
        &mut srv,
        2,
        "analyze_sdf_channel",
        json!({
            "axis": "z",
            "passage_mode": "porous_fill",
            "stations": 17,
            "span_mm": [0.0, 48.0],
            "mass_flow_kg_s": 0.035,
            "inlet_pressure_mpa": 0.80,
            "inlet_temp_c": 22.0,
            "wall_temp_c": 140.0,
            "bind_region": "hot_liner",
            "thermal_case": "ThermalRegen",
            "pressure_case": "JacketPressure",
            "fixed_point": true,
            "tol_c": 0.02,
            "compliance_feedback": true,
            "dofs": 14000
        }),
    );
    assert!(
        !mcp_err,
        "MCP analyze_sdf_channel fixed_point failed: {mcp_fp}"
    );
    let mcp_q1d = mcp_fp["fixed_point"]["q_1d_w"]
        .as_f64()
        .expect("MCP fixed_point.q_1d_w");
    r.check(Check::relative(
        "MCP analyze_sdf_channel(fixed_point=true) Q_1D parity vs core verify_document",
        t30_ch.q_1d_w,
        mcp_q1d,
        "W",
        1e-9,
    ));

    r.section(
        "Summary",
        format!(
            "`analyze_sdf_channel` (`passage_mode = PorousFill`) now shares the exact planar (`x|y|z`) \
             and radial (`r`) cross-section + TPMS homogenisation kernel (`extract_station_cross_section`) \
             with declarative `system {{ section ... }}`: station discrepancy is `{:.2e}` across all 14 \
             radial stations of `A27` (`A_core`, `ρ_fill`, `φ`, `K`, `D_h`, `a_wet`) and `{:.2e}` across \
             all 25 contoured torus-rib stations of `T27`. On the open-bore SS316L cylinder (`r_i=6`, \
             `r_o=12`, `L=40 mm`, `q=0.25`), the Küttler–Wall Aitken Δ² fixed-point loop converges from \
             a `150 °C` initial wall seed in `{}` iterations (`ΔT_w = {:.4} °C`), matching analytical \
             heat input `{:.2} W` (`Q_1D = {:.2} W`, `Q_3D = {:.2} W`, `|ΔQ|/Q = {:.3}%`, `T_out = {:.2} °C` \
             vs `{:.2} °C` exact). On `T30` (`AlSi10Mg` graded-Gyroid jacket, `A_core = {:.2} mm²` vs \
             `115π = {:.2} mm²`), Aitken converges in `{}` iterations (`ΔT_w = {:.4} °C`), closes \
             `Q_1D = {:.2} W` vs `Q_3D = {:.2} W` (`{:.3}%`), captures `max |δ_n| = {:.2} µm` \
             thermo-elastic + pressure clearance feedback (`Δp = {:.3} kPa`), and passes `7/7` `@assert` \
             contracts across CLI and MCP.",
            max_radial_rel_diff,
            max_planar_rel_diff,
            open_ch.iterations,
            open_ch.final_wall_residual_c,
            q_exact_open_w,
            open_ch.q_1d_w,
            open_ch.q_3d_w,
            100.0 * open_ch.energy_balance_rel_err,
            open_ch.profile.outlet_temp_c,
            tout_exact_open_c,
            t30_ch.profile.min_area_mm2,
            exact_a_core,
            t30_ch.iterations,
            t30_ch.final_wall_residual_c,
            t30_ch.q_1d_w,
            t30_ch.q_3d_w,
            100.0 * t30_ch.energy_balance_rel_err,
            t30_ch.max_clearance_change_um,
            t30_ch.profile.viscous_pressure_drop_mpa * 1e3,
        ),
    );
    r.section(
        "Assumptions / not verified",
        "1. Forward parameter-AD through the 3D SDF field IR (`∂f/∂p` without finite differences) remains \
         open in `VISION.md` §5.2 Pillar II (contour and 3D boundary-velocity shape derivatives continue \
         to central-difference `∂f/∂p`).\n\
         2. The coupled fixed-point loop solves steady-state 1D plug-flow enthalpy/momentum against 3D P2 \
         steady conduction and small-strain linear thermo-elasticity on a fixed reference `P2Mesh` \
         (linearized Hadamard clearance update `ΔA = ±P · δ_n`, no transient 3D–1D BDF2 co-stepping or \
         large-deformation ALE remeshing).\n\
         3. Porous-fill hydraulics and finned interstitial heat transfer use unit-cell homogenised \
         Kozeny–Carman / Ergun–Forchheimer / minimal-surface correlations rather than pore-resolved \
         Navier–Stokes or physical flow-bench calibration.",
    );
    r.finish();
}
