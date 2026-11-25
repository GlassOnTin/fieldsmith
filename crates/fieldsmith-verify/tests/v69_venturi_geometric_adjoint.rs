//! V69 Verification Suite: A23 Venturi let-driven throat geometry & two-way section adjoint.
//! Wires the previously-declared-but-unconsumed `let r_throat` into the bore via a constraint
//! sketch + `sketchfeature revolve_cut`, adds a `design r_throat` geometry lever, and verifies
//! the geometric adjoint d(dp_throat)/d(r_throat) is real (non-zero, negative) and that a let
//! edit actually re-feeds the 3D section geometry (Pillar II item 2 residual).

use fieldsmith_doc::fsm;
use fieldsmith_mcp::Server;
use fieldsmith_verify::{Check, Report};
use serde_json::{json, Value};
use std::f64::consts::PI;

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

fn section<'a>(solve: &'a Value, name: &str) -> &'a Value {
    solve["single"]["system"]["sections"]
        .as_array()
        .and_then(|a| a.iter().find(|s| s["name"] == json!(name)))
        .unwrap_or_else(|| panic!("missing section {name}"))
}

fn objective(solve: &Value, name: &str) -> f64 {
    solve["single"]["system"]["objectives"]
        .as_array()
        .and_then(|a| a.iter().find(|o| o["name"] == json!(name)))
        .and_then(|o| o["value"].as_f64())
        .unwrap_or_else(|| panic!("missing objective {name}"))
}

/// Emit `docs/verification/V69.md`. Drives the MCP declarative path on A23 and verifies the
/// throat geometry is genuinely let-driven: the geometric adjoint is non-zero and correctly
/// signed, the extracted throat area matches π·r_throat², and a set_let edit moves the geometry.
/// One-sided targets are 0/1 indicators (the V56 convention).
#[test]
fn v69_report() {
    let mut r = Report::new(
        "V69",
        "A23 Venturi Let-Driven Throat Geometry & Two-Way 3D Section Adjoint",
    );

    let a23_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/analytic/A23-sdf-venturi-section-and-coupled-1d-flow.fsm");
    let a23_raw = std::fs::read_to_string(&a23_path).expect("read A23 example .fsm");

    // Round-trip the sketchfeature + system section declarations.
    let doc = fsm::parse(&a23_raw).expect("A23 must parse with the let-driven bore sketch");
    let rt = fsm::parse(&fsm::print(&doc)).expect("A23 must reparse");
    let sk_ok = rt.sketch_features.len() == doc.sketch_features.len()
        && rt.system_block.as_ref().map(|s| s.sections.len())
            == doc.system_block.as_ref().map(|s| s.sections.len());
    r.check(Check::absolute(
        "A23 sketchfeature + system sections round-trip",
        1.0,
        if sk_ok { 1.0 } else { 0.0 },
        "-",
        0.0,
    ));

    let mut srv = Server::new();
    let (open_err, open) = mcp_tool_call(&mut srv, 1, "open", json!({"doc": a23_raw}));
    assert!(!open_err, "open A23 failed: {open}");

    // Geometric adjoint through the let-driven sketch → section re-extraction chain.
    let (sys_err, sys) = mcp_tool_call(&mut srv, 2, "solve_coupled_system", json!({}));
    assert!(!sys_err, "solve_coupled_system A23 failed: {sys}");
    // objectives: dp_throat(0), dp_exit(1), t_exit(2); designs: mdot(0), r_throat(1).
    let d_dp_dr = sys["analysis"]["design_sensitivities"][0][1]
        .as_f64()
        .expect("d(dp_throat)/d(r_throat)");
    r.check(Check::absolute(
        "Geometric adjoint d(dp_throat)/d(r_throat) < 0 (wider throat → less suction)",
        1.0,
        if d_dp_dr < 0.0 { 1.0 } else { 0.0 },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "Geometric adjoint non-zero (guards silent compiled_for_design section fallback)",
        1.0,
        if d_dp_dr.abs() > 1e-6 { 1.0 } else { 0.0 },
        "-",
        0.0,
    ));

    // Nominal extracted geometry (r_throat = 4): A_throat = π·4², D_h = 2·4.
    let (solve_err, solve) =
        mcp_tool_call(&mut srv, 3, "solve", json!({"kind":"solve","dofs":14000}));
    assert!(!solve_err, "MCP A23 solve failed: {solve}");
    r.check(Check::relative(
        "Extracted throat bore area A_flow.min = π·r_throat² (r_throat = 4)",
        16.0 * PI,
        section(&solve, "A_flow")["min"]
            .as_f64()
            .expect("A_flow.min"),
        "mm²",
        0.005,
    ));
    r.check(Check::relative(
        "Extracted throat hydraulic diameter D_h.min = 2·r_throat",
        8.0,
        section(&solve, "D_h")["min"].as_f64().expect("D_h.min"),
        "mm",
        0.005,
    ));
    let dp_nominal = objective(&solve, "dp_throat");

    // @assert contracts pass at nominal (before perturbing r_throat away from the assert target).
    let (ver_err, ver) = mcp_tool_call(&mut srv, 4, "verify", json!({"dofs":14000}));
    assert!(!ver_err, "A23 verify failed: {ver}");
    r.check(Check::absolute(
        "A23 literate @assert contracts pass verify at nominal",
        1.0,
        if ver["status"] == json!("ok") {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));

    // Perturb the geometry lever: set_let r_throat=5 must re-feed the sketch → bore → sections.
    let (set_err, set) = mcp_tool_call(
        &mut srv,
        5,
        "set_let",
        json!({"name":"r_throat","value":5.0}),
    );
    assert!(!set_err, "set_let r_throat failed: {set}");
    let (solve2_err, solve2) =
        mcp_tool_call(&mut srv, 6, "solve", json!({"kind":"solve","dofs":14000}));
    assert!(!solve2_err, "A23 solve after set_let failed: {solve2}");
    r.check(Check::relative(
        "set_let r_throat=5 moves throat area to 25π (geometry genuinely re-fed)",
        25.0 * PI,
        section(&solve2, "A_flow")["min"]
            .as_f64()
            .expect("A_flow.min perturbed"),
        "mm²",
        0.005,
    ));
    let dp_wider = objective(&solve2, "dp_throat");
    r.check(Check::absolute(
        "Wider throat reduces Bernoulli suction dp_throat",
        1.0,
        if dp_wider < dp_nominal { 1.0 } else { 0.0 },
        "-",
        0.0,
    ));

    r.section(
        "Summary",
        format!(
            "A23's venturi bore is now a constraint sketch (radii bound to let r_in/r_throat via \
             horizontal_distance expr) projected as a sketchfeature revolve_cut, with a design \
             r_throat geometry lever in the venturi_1d system block. The two-way section adjoint \
             d(dp_throat)/d(r_throat) = {:.5} kPa/mm is non-zero and negative (wider throat → less \
             suction). At nominal r_throat=4 the extracted throat area is π·4² and D_h=2·4; the \
             @assert contracts pass verify. set_let r_throat=5 re-feeds the sketch → bore → \
             sections: throat area moves to 25π and dp_throat drops {:.4} → {:.4} kPa. The \
             previously-declared-but-unconsumed r_throat lever now drives real geometry.",
            d_dp_dr, dp_nominal, dp_wider,
        ),
    );
    r.section(
        "Limits",
        "The geometric derivative is a central finite difference through locked-grid section \
             re-extraction (compiled_for_design), not exact AD through marching squares; the \
             non-zero sign gate guards the silent fallback to stale sections on extraction \
             failure. The sketch is fully constrained (0 DOF) at nominal; the let-driven radii \
             re-solve via sync_sketch_features on each let edit. The 3D FEA is at 14 k DOF. \
             One-sided targets are 0/1 indicators (the V56 convention).",
    );
    r.finish();
}
