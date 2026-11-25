//! V70 Verification Suite: T8 Pilkington Float-Bath state→3D projection. Adds the missing
//! `build_3d_fsm_from_state` override (the builder was design-only) projecting the solved
//! upstream lateral glass/tin temperature onto the hot_spout casing face as a continuous
//! `temp_fn="lerp(y,…)"`, normalized from the real-scale 2D grid (metres) onto the 216 mm
//! miniature face (Pillar II item 1).

use fieldsmith_doc::spatial::SpatialFn;
use fieldsmith_mcp::Server;
use fieldsmith_solve::float_bath::{CffCase, FloatBathCoaterDesignSystem};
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

/// Station coordinates parsed from a `lerp(y, s0, v0, s1, v1, …)` expression.
fn lerp_stations(expr: &str) -> Vec<f64> {
    let body = expr.trim_start_matches("lerp(y,").trim_end_matches(')');
    body.split(',')
        .enumerate()
        .filter(|(i, _)| i % 2 == 0)
        .filter_map(|(_, t)| t.trim().parse::<f64>().ok())
        .collect()
}

/// Emit `docs/verification/V70.md`. Drives the real MCP pack path (open T8 → solve_coupled_system
/// with sync_cad → inspect the synced hot_spout BC → 3D FEA), independently recomputes the
/// upstream lateral temperature via extract_visual_fields, and guards the real-scale→miniature
/// coordinate normalization. One-sided targets are 0/1 indicators (the V56 convention).
#[test]
fn v70_report() {
    let mut r = Report::new(
        "V70",
        "T8 Float-Bath Solved Upstream Lateral Temperature Projection onto the hot_spout Face",
    );

    let t8_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/case-studies/T8-float-bath-cvd-coater.fsm");
    let t8_text = std::fs::read_to_string(&t8_path).expect("read T8 example .fsm");

    let mut srv = Server::new();
    let (open_err, open) = mcp_tool_call(&mut srv, 1, "open", json!({"doc": t8_text}));
    assert!(!open_err, "open T8 failed: {open}");
    let (solve_err, solve) = mcp_tool_call(&mut srv, 2, "solve_coupled_system", json!({}));
    assert!(!solve_err, "solve_coupled_system T8 failed: {solve}");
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

    let (_, insp) = mcp_tool_call(&mut srv, 3, "inspect", json!({}));
    let spout_expr = insp["temperatures"]
        .as_array()
        .and_then(|a| a.iter().find(|t| t["id"] == json!("spout_hot")))
        .and_then(|t| t["expr"].as_str())
        .unwrap_or_default();
    r.check(Check::absolute(
        "Synced hot_spout BC is a continuous lerp(y, …) field",
        1.0,
        if spout_expr.starts_with("lerp(y,") {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    let f = SpatialFn::compile(spout_expr).expect("synced spout temp_fn compiles");

    // Independent reference: recompute the upstream lateral temperature from the converged state.
    let sys =
        FloatBathCoaterDesignSystem::new(CffCase::uk5_reference().expect("uk5 reference case"), 10);
    let vf = sys.extract_visual_fields(&state, &design_p, &theta);
    let ny = vf.ny;
    let r_ny = vf.r_ny;
    let y0 = &vf.y_m[0];
    let y_min = y0.iter().cloned().fold(f64::INFINITY, f64::min);
    let y_max = y0.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let span = (y_max - y_min).max(1e-6);
    let mut max_rel_err = 0.0_f64;
    let mut t_min = f64::INFINITY;
    let mut t_max = f64::NEG_INFINITY;
    for (j, &y) in y0.iter().enumerate().take(ny) {
        let t = if j < r_ny {
            vf.glass_temp_c[0][j]
        } else {
            vf.tin_temp_c[0][j]
        };
        let y3d = -32.0 + 64.0 * (y - y_min) / span;
        let got = f.eval([0.0, y3d, 0.0]);
        max_rel_err = max_rel_err.max(((got - t) / t).abs());
        t_min = t_min.min(got);
        t_max = t_max.max(got);
    }
    r.check(Check::absolute(
        "hot_spout temp_fn fidelity vs recomputed upstream lateral T (max rel err)",
        0.0,
        max_rel_err,
        "-",
        1e-6,
    ));
    r.check(Check::absolute(
        "Upstream lateral temperature profile non-constant",
        1.0,
        if t_max - t_min > 1.0 { 1.0 } else { 0.0 },
        "-",
        0.0,
    ));

    // Scale-mapping guard: the projection knots must span the 64 mm miniature face, not the
    // real-scale metre grid (catches a missing normalization).
    let stations = lerp_stations(spout_expr);
    let knot_span = stations.iter().cloned().fold(f64::NEG_INFINITY, f64::max)
        - stations.iter().cloned().fold(f64::INFINITY, f64::min);
    r.check(Check::relative(
        "Projection knot span equals the 64 mm hot_spout face (real-scale→miniature normalized)",
        64.0,
        knot_span,
        "mm",
        0.01,
    ));

    let (fea_err, fea) = mcp_tool_call(&mut srv, 4, "solve", json!({"kind":"solve","h":4.0}));
    assert!(!fea_err, "3D FEA solve after T8 projection failed: {fea}");
    let vm = fea["single"]["cases"][0]["max_von_mises"]
        .as_f64()
        .expect("max_von_mises");
    r.check(Check::absolute(
        "3D thermo-elastic stress finite and positive under projected spout field",
        1.0,
        if vm > 0.0 && vm.is_finite() { 1.0 } else { 0.0 },
        "-",
        0.0,
    ));

    r.section(
        "Summary",
        format!(
            "The pilkington_float_bath_cvd_coater_v1 pack now projects its converged 2D state onto \
             the 3D twin: the upstream (i=0) lateral glass/tin temperature is mapped onto the \
             hot_spout casing face (x=−116 mm, y∈[−32,32]) as temp_fn=\"lerp(y,…)\", normalized \
             from the real-scale metre grid onto the 216 mm miniature (knot span {:.2} mm). The \
             synced field reproduces the independently recomputed upstream lateral temperature \
             (max rel err {:.2e}), spans {:.1}–{:.1} °C, and the 3D P2 thermo-elastic solve \
             converges with σ_vm = {:.4} MPa. The coater_slot water-cooling BC remains a scalar \
             coolant setpoint (a controlled quantity, not a solved spatial field).",
            knot_span, max_rel_err, t_min, t_max, vm,
        ),
    );
    r.section(
        "Limits",
        "The projection maps the solved upstream lateral temperature onto the hot_spout face as a \
             Dirichlet field re-evaluated on each solve/edit (one-way 2D→3D), not a converged \
             3D-FEA↔2D fixed point. The lateral coordinate is normalized linearly from the 2D grid \
             extent onto the face's [−32,32] mm span; the coater_slot coolant temperature stays a \
             scalar setpoint. Fidelity is checked against an independent extract_visual_fields \
             recompute from the same converged state; the 3D FEA is a convergence check at h=4 mm, \
             not a refined stress study. One-sided targets are 0/1 indicators (the V56 convention).",
    );
    r.finish();
}
