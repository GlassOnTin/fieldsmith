//! V67 Verification Suite: T9 Annular Swirl Spray Combustor continuous 1D→3D projection.
//! Upgrades the pack's former single peak liner-T scalar to a continuous axial `lerp(z,…)`
//! liner-wall temperature field on the chamber bore, and verifies the synced BC reproduces
//! the converged monolithic state station-by-station (Pillar II item 1).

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

/// Emit `docs/verification/V67.md`. Drives the real MCP pack path (open T9 → solve_coupled_system
/// with sync_cad → inspect the synced 3D BC → 3D FEA), then checks the projected liner-wall
/// temperature field against the converged monolithic state. One-sided targets are 0/1
/// indicators (the V56 convention).
#[test]
fn v67_report() {
    let mut r = Report::new(
        "V67",
        "T9 Swirl Combustor Continuous 1D Axial Liner-Wall Projection onto the 3D Chamber Bore",
    );

    let t9_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/case-studies/T9-swirl-atomiser-low-nox-combustor.fsm");
    let t9_text = std::fs::read_to_string(&t9_path).expect("read T9 example .fsm");

    let mut srv = Server::new();
    let (open_err, open) = mcp_tool_call(&mut srv, 1, "open", json!({"doc": t9_text}));
    assert!(!open_err, "open T9 failed: {open}");

    let (solve_err, solve) = mcp_tool_call(&mut srv, 2, "solve_coupled_system", json!({}));
    assert!(!solve_err, "solve_coupled_system T9 failed: {solve}");
    assert_eq!(
        solve["synced_to_cad_doc"],
        json!(true),
        "expected sync_cad projection: {solve}"
    );

    // Converged monolithic state: T_liner (K) at DOF offset +3 per station.
    let state: Vec<f64> = solve["analysis"]["state"]
        .as_array()
        .expect("analysis.state array")
        .iter()
        .map(|v| v.as_f64().expect("state f64"))
        .collect();
    let fallback_liner_k = solve["swirl_combustor"]["liner_wall_temp_k"]
        .as_f64()
        .expect("swirl_combustor.liner_wall_temp_k");
    let n = state.len() / 4;
    assert!(
        n > 1,
        "expected multi-station swirl state, got {} dofs",
        state.len()
    );

    // Inspect the synced 3D temperature BC on hot_combustor_wall.
    let (_, insp) = mcp_tool_call(&mut srv, 3, "inspect", json!({}));
    let temps = insp["temperatures"].as_array().expect("temperatures array");
    let flame = temps
        .iter()
        .find(|t| t["id"] == json!("flame_zone"))
        .expect("flame_zone temperature BC");
    let expr = flame["expr"].as_str().unwrap_or_default();
    r.check(Check::absolute(
        "Synced liner BC is a continuous lerp(z, …) field",
        1.0,
        if expr.starts_with("lerp(z,") {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    let f = SpatialFn::compile(expr).expect("synced temp_fn must compile as a SpatialFn");

    // Fidelity: at each station knot z_3d = 43 + i·60/(n−1) the field must reproduce the
    // converged liner temperature (°C). The builder uses full-precision knots, so this is tight.
    let mut max_rel_err = 0.0_f64;
    let mut profile_min = f64::INFINITY;
    let mut profile_max = f64::NEG_INFINITY;
    let mut peak_state_c = f64::NEG_INFINITY;
    for i in 0..n {
        let tl_k = state[i * 4 + 3];
        let expected_c = if tl_k > 273.15 {
            tl_k
        } else {
            fallback_liner_k
        } - 273.15;
        let z3d = 43.0 + (i as f64) * 60.0 / ((n - 1) as f64);
        let got = f.eval([0.0, 0.0, z3d]);
        let rel = ((got - expected_c) / expected_c).abs();
        max_rel_err = max_rel_err.max(rel);
        profile_min = profile_min.min(got);
        profile_max = profile_max.max(got);
        peak_state_c = peak_state_c.max(expected_c);
    }
    r.check(Check::absolute(
        "Liner temp_fn fidelity vs converged state (max rel err over stations)",
        0.0,
        max_rel_err,
        "-",
        1e-6,
    ));
    r.check(Check::absolute(
        "Liner profile is non-constant (max − min > 1 K, not the old scalar)",
        1.0,
        if profile_max - profile_min > 1.0 {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    let peak_fn_c = f.eval([0.0, 0.0, 101.0]).max(f.eval([0.0, 0.0, 43.0]));
    // The profile peak over the whole span (sample finely to catch an interior maximum).
    let mut peak_fn_span = f64::NEG_INFINITY;
    for k in 0..=116 {
        let z = 43.0 + (k as f64) * 0.5;
        peak_fn_span = peak_fn_span.max(f.eval([0.0, 0.0, z]));
    }
    let _ = peak_fn_c;
    r.check(Check::relative(
        "Projected peak liner temperature ≈ converged peak state T_liner",
        peak_state_c,
        peak_fn_span,
        "°C",
        1e-3,
    ));

    // 3D thermo-elastic FEA on the projected continuous BC must converge with finite stress.
    let (fea_err, fea) = mcp_tool_call(&mut srv, 4, "solve", json!({"kind":"solve","h":4.0}));
    assert!(!fea_err, "3D FEA solve after T9 projection failed: {fea}");
    let vm = fea["single"]["cases"][0]["max_von_mises"]
        .as_f64()
        .expect("max_von_mises");
    r.check(Check::absolute(
        "3D thermo-elastic stress finite and positive under projected liner field",
        1.0,
        if vm > 0.0 && vm.is_finite() { 1.0 } else { 0.0 },
        "-",
        0.0,
    ));

    r.section(
        "Summary",
        format!(
            "The annular_swirl_spray_combustor_v1 pack projects its converged {}-station liner-wall \
             temperature state onto the 3D chamber bore (z ∈ [43, 101] mm) as a continuous \
             temp_fn=\"lerp(z, …)\" on hot_combustor_wall, replacing the former single peak scalar. \
             The synced field reproduces the converged state station-by-station (max rel err \
             {:.2e}), spans {:.1}–{:.1} °C (peak {:.1} °C vs state peak {:.1} °C), and the 3D P2 \
             thermo-elastic solve converges with σ_vm = {:.4} MPa. The orifice side (z 22..38) \
             inherits the inlet liner value via lerp clamping (cold injector end).",
            n, max_rel_err, profile_min, profile_max, peak_fn_span, peak_state_c, vm,
        ),
    );
    r.section(
        "Limits",
        "The projection maps the 1D monolithic liner-wall state (effusion-cooled wall energy \
         balance) onto the 3D bore as a Dirichlet temperature field; it is a one-way 1D→3D BC \
         projection re-evaluated on each solve/edit, not a converged 3D-FEA↔1D fixed point. The \
         HX coolant side stays a scalar Robin BC (not the axial closure target). Fidelity is \
         checked at the station knots against the same converged state the builder projects; \
         the 3D FEA is a reachability/convergence check at h=4 mm, not a refined stress study. \
         One-sided targets are 0/1 indicators (the V56 convention).",
    );
    r.finish();
}
