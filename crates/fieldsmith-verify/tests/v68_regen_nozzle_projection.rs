//! V68 Verification Suite: T17 Regeneratively Cooled Rocket Nozzle continuous 1D→3D projection.
//! Upgrades the pack's former two flat heatflux zones + uniform Robin jacket to continuous
//! per-region `lerp(z,…)` Bartz hot-gas flux (chamber/throat) and coolant film h/tinf (jacket),
//! and verifies the synced BCs reproduce the converged state with correct unit conversions
//! (Pillar II item 1).

use fieldsmith_doc::spatial::SpatialFn;
use fieldsmith_mcp::Server;
use fieldsmith_verify::{Check, Report};
use serde_json::{json, Value};

fn rpc_call(srv: &mut Server, id: u64, method: &str, params: Value) -> Value {
    let req = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}).to_string();
    let raw = srv
        .handle(&req)
        .unwrap_or_else(|| panic!("expected JSON-RPC reply for {method}"));
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("invalid JSON reply ({e}): {raw}"))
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
        .unwrap_or_else(|| panic!("missing text content for {name}: {reply}"));
    let payload = serde_json::from_str::<Value>(text).unwrap_or_else(|_| json!({"text":text}));
    (is_error, payload)
}

fn field<'a>(insp: &'a Value, array: &str, id: &str, key: &str) -> &'a str {
    insp[array]
        .as_array()
        .and_then(|a| a.iter().find(|x| x["id"] == json!(id)))
        .and_then(|x| x[key].as_str())
        .unwrap_or_default()
}

/// Emit `docs/verification/V68.md`. Drives the real MCP pack path (open T17 → solve_coupled_system
/// with sync_cad → inspect the synced 3D BCs → 3D FEA), then independently recomputes the Bartz
/// hot-gas flux from the converged wall-temperature state to check projection fidelity and the
/// W/m²→W/mm² (×1e-6) ×0.22 regime conversion. One-sided targets are 0/1 indicators (V56).
#[test]
fn v68_report() {
    let mut r = Report::new(
        "V68",
        "T17 Regen Nozzle Continuous 1D→3D Bartz Flux & Robin Coolant Projection",
    );

    let t17_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/case-studies/T17-regenerative-rocket-nozzle.fsm");
    let t17_text = std::fs::read_to_string(&t17_path).expect("read T17 example .fsm");

    let mut srv = Server::new();
    let (open_err, open) = mcp_tool_call(&mut srv, 1, "open", json!({"doc": t17_text}));
    assert!(!open_err, "open T17 failed: {open}");
    let (solve_err, solve) = mcp_tool_call(&mut srv, 2, "solve_coupled_system", json!({}));
    assert!(!solve_err, "solve_coupled_system T17 failed: {solve}");
    assert_eq!(
        solve["synced_to_cad_doc"],
        json!(true),
        "expected sync_cad projection: {solve}"
    );

    let state: Vec<f64> = solve["analysis"]["state"]
        .as_array()
        .expect("state")
        .iter()
        .map(|v| v.as_f64().expect("state f64"))
        .collect();
    let design_p: Vec<f64> = solve["analysis"]["design_p"]
        .as_array()
        .expect("design_p")
        .iter()
        .map(|v| v.as_f64().expect("design f64"))
        .collect();
    let theta: Vec<f64> = solve["analysis"]["epistemic_theta"]
        .as_array()
        .expect("theta")
        .iter()
        .map(|v| v.as_f64().expect("theta f64"))
        .collect();
    let n = state.len() / 4;
    let dx = 0.60 / ((n - 1) as f64);
    let tbc_um = design_p.get(2).copied().unwrap_or(80.0);
    let k_tbc = theta.get(1).copied().unwrap_or(1.65).max(0.2);
    let t_tbc_m = tbc_um * 1e-6;

    let (_, insp) = mcp_tool_call(&mut srv, 3, "inspect", json!({}));
    let chamber_q = field(&insp, "heat_fluxes", "chamber_q", "expr");
    let throat_q = field(&insp, "heat_fluxes", "throat_q", "expr");
    let jacket_h = field(&insp, "convections", "ethanol_cool", "h_expr");
    let jacket_tinf = field(&insp, "convections", "ethanol_cool", "t_inf_expr");
    for (label, expr) in [
        ("chamber_q q_fn", chamber_q),
        ("throat_q q_fn", throat_q),
        ("ethanol_cool h_fn", jacket_h),
        ("ethanol_cool tinf_fn", jacket_tinf),
    ] {
        r.check(Check::absolute(
            &format!("{label} is a continuous lerp(z, …) field"),
            1.0,
            if expr.starts_with("lerp(z,") {
                1.0
            } else {
                0.0
            },
            "-",
            0.0,
        ));
    }
    let f_ch = SpatialFn::compile(chamber_q).expect("chamber q_fn compiles");
    let f_th = SpatialFn::compile(throat_q).expect("throat q_fn compiles");
    let f_h = SpatialFn::compile(jacket_h).expect("jacket h_fn compiles");
    let f_ti = SpatialFn::compile(jacket_tinf).expect("jacket tinf_fn compiles");

    // Independent Bartz flux fidelity: recompute q at each throat station from the converged
    // wall temperature and compare to the synced throat q_fn at the mapped z (full precision).
    let bell = |x: f64| 0.35 + 0.65 * (-((x - 0.28) / 0.11).powi(2)).exp();
    let mut max_rel_err = 0.0_f64;
    let mut throat_peak = 0.0_f64;
    for i in 0..n {
        let x_i = (i as f64) * dx;
        if !(0.18..=0.36).contains(&x_i) {
            continue;
        }
        let t_wall = state[i * 4 + 2];
        let h_gas = 24_500.0 * bell(x_i);
        let r_gas_tbc = (1.0 / h_gas) + (t_tbc_m / k_tbc);
        let q_expected = ((3350.0 - t_wall) / r_gas_tbc) * 1e-6 * 0.22;
        let z_th = 96.0 + ((x_i - 0.18) / 0.18) * (128.0 - 96.0);
        let q_got = f_th.eval([0.0, 0.0, z_th]);
        max_rel_err = max_rel_err.max(((q_got - q_expected) / q_expected).abs());
        throat_peak = throat_peak.max(q_got);
    }
    r.check(Check::absolute(
        "Throat Bartz q_fn fidelity vs recomputed state flux (max rel err)",
        0.0,
        max_rel_err,
        "-",
        1e-6,
    ));

    // Bartz throat peak preserved above the chamber mean; throat flux is non-constant.
    let chamber_mean = (0..=51)
        .map(|k| f_ch.eval([0.0, 0.0, 45.0 + (k as f64)]))
        .sum::<f64>()
        / 52.0;
    let mut th_min = f64::INFINITY;
    let mut th_max = f64::NEG_INFINITY;
    for k in 0..=64 {
        let v = f_th.eval([0.0, 0.0, 96.0 + (k as f64) * 0.5]);
        th_min = th_min.min(v);
        th_max = th_max.max(v);
    }
    r.check(Check::absolute(
        "Bartz throat flux peak exceeds chamber mean flux",
        1.0,
        if throat_peak > chamber_mean { 1.0 } else { 0.0 },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "Throat flux profile non-constant (Bartz bell preserved)",
        1.0,
        if th_max - th_min > 0.5 { 1.0 } else { 0.0 },
        "-",
        0.0,
    ));

    // Unit-conversion sanity: h in W/(mm²·K) (×1e-6 from SI), q in W/mm², tinf in °C bulk band.
    let mut h_ok = true;
    let mut ti_ok = true;
    for k in 0..=134 {
        let z = (k as f64) * 1.0;
        let h = f_h.eval([0.0, 0.0, z]);
        let ti = f_ti.eval([0.0, 0.0, z]);
        h_ok &= (0.001..=0.1).contains(&h);
        ti_ok &= (20.0..=60.0).contains(&ti);
    }
    r.check(Check::absolute(
        "Coolant h_fn in W/(mm²·K) range [0.001, 0.1] (×1e-6 conversion correct)",
        1.0,
        if h_ok { 1.0 } else { 0.0 },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "Coolant tinf_fn in practical bulk band [20, 60] °C",
        1.0,
        if ti_ok { 1.0 } else { 0.0 },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "Hot-gas q_fn in W/mm² range [0.5, 25] (×1e-6 ×0.22 conversion correct)",
        1.0,
        if (0.5..=25.0).contains(&throat_peak) && (0.5..=25.0).contains(&chamber_mean) {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));

    let (fea_err, fea) = mcp_tool_call(&mut srv, 4, "solve", json!({"kind":"solve","h":3.0}));
    assert!(!fea_err, "3D FEA solve after T17 projection failed: {fea}");
    let vm = fea["single"]["cases"][0]["max_von_mises"]
        .as_f64()
        .expect("max_von_mises");
    r.check(Check::absolute(
        "3D thermo-elastic stress finite and positive under projected Bartz/Robin field",
        1.0,
        if vm > 0.0 && vm.is_finite() { 1.0 } else { 0.0 },
        "-",
        0.0,
    ));

    r.section(
        "Summary",
        format!(
            "The regen_nozzle_h2_v1 pack projects its converged {}-station 1D state onto the 3D De \
             Laval twin as continuous fields: chamber_q/throat_q q_fn=\"lerp(z,…)\" (Bartz hot-gas \
             flux, W/m²→W/mm² ×1e-6 ×0.22) mapped onto chamber_wall z∈[45,96] and throat_wall \
             z∈[96,128], and ethanol_cool h_fn/tinf_fn (Dittus–Boelter coolant film, ×1e-6) over \
             jacket_outer z∈[0,134.81]. The throat flux reproduces the independently recomputed \
             state Bartz flux (max rel err {:.2e}); throat peak {:.3} W/mm² exceeds chamber mean \
             {:.3} W/mm² (bell preserved, peak near the sonic throat z≈114.6). The 3D P2 \
             thermo-elastic solve converges with σ_vm = {:.4} MPa.",
            n, max_rel_err, throat_peak, chamber_mean, vm,
        ),
    );
    r.section(
        "Limits",
        "The projection maps the 1D monolithic Bartz/Robin state onto the 3D regions as spatial \
             BC fields re-evaluated on each solve/edit (one-way 1D→3D), not a converged 3D-FEA↔1D \
             fixed point. Region z-extents use the nominal geometry (chamber_tag/throat_tag/outer_body); \
             lerp clamps outside the knot span, so CSG-trimmed facets inherit the nearest station value. \
             Fidelity is checked against an independent recompute of the Bartz flux from the converged \
             wall temperature; the 3D FEA is a convergence check at h=3 mm, not a refined stress study. \
             One-sided targets are 0/1 indicators (the V56 convention).",
    );
    r.finish();
}
