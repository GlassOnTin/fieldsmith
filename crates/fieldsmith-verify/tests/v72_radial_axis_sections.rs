//! V72 Verification Suite: radial-axis (`r`) sections for the 3D→1D channel feedback. Extends the
//! shipped `section` / `analyze_sdf_channel` path with an axisymmetric annular passage model
//! A(r) = 2πr·b(r), D_h = 2b, feeding the 1D hydraulic/thermal residuals; the planar x/y/z path is
//! unchanged (Pillar II item 2 residual).

use fieldsmith_core::channel::{analyze_sdf_channel, ChannelAxis, ChannelFlowSpec};
use fieldsmith_doc::fsm;
use fieldsmith_mcp::Server;
use fieldsmith_verify::{Check, Report};
use serde_json::{json, Value};
use std::f64::consts::PI;
use std::path::PathBuf;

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

fn read_example(rel: &str) -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples")
        .join(rel);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("read {}: {e}", p.display()))
}

fn section<'a>(solve: &'a Value, name: &str) -> &'a Value {
    solve["single"]["system"]["sections"]
        .as_array()
        .and_then(|a| a.iter().find(|s| s["name"] == json!(name)))
        .unwrap_or_else(|| panic!("missing section {name}"))
}

/// Emit `docs/verification/V72.md`. One-sided targets are 0/1 indicators (the V56 convention).
#[test]
fn v72_report() {
    let mut r = Report::new(
        "V72",
        "Radial-Axis (r) Annular Sections A(r)=2πr·b, D_h=2b Feeding the 1D Channel Residuals",
    );

    let a26_raw = read_example("analytic/A26-radial-annular-diffuser-sections.fsm");
    let a26 = fsm::parse(&a26_raw).expect("A26 radial-section doc must parse");
    let problems = a26.validate();
    r.check(Check::absolute(
        "A26 radial axis=r sections parse and validate",
        0.0,
        problems.len() as f64,
        "problems",
        0.0,
    ));

    // Declarative radial sections feed the 1D residual; extracted A(r)/D_h match the annular model.
    let mut srv = Server::new();
    let (open_err, open) = mcp_tool_call(&mut srv, 1, "open", json!({"doc": a26_raw}));
    assert!(!open_err, "open A26 failed: {open}");
    let (solve_err, solve) =
        mcp_tool_call(&mut srv, 2, "solve", json!({"kind":"solve","dofs":12000}));
    assert!(!solve_err, "MCP A26 solve failed: {solve}");
    let b = 4.0_f64; // annular gap
    r.check(Check::relative(
        "Radial inlet flow area A(6) = 2π·6·b",
        2.0 * PI * 6.0 * b,
        section(&solve, "A_flow")["entry"]
            .as_f64()
            .expect("A_flow.entry"),
        "mm²",
        0.01,
    ));
    r.check(Check::relative(
        "Radial outlet flow area A(19) = 2π·19·b",
        2.0 * PI * 19.0 * b,
        section(&solve, "A_flow")["exit"]
            .as_f64()
            .expect("A_flow.exit"),
        "mm²",
        0.01,
    ));
    r.check(Check::relative(
        "Radial hydraulic diameter D_h = 2b (parallel-plate limit)",
        2.0 * b,
        section(&solve, "D_h")["mean"].as_f64().expect("D_h.mean"),
        "mm",
        0.01,
    ));
    let (ver_err, ver) = mcp_tool_call(&mut srv, 3, "verify", json!({"dofs":12000}));
    assert!(!ver_err, "A26 verify failed: {ver}");
    r.check(Check::absolute(
        "A26 radial @assert contracts (A entry/exit, D_h, Δp) pass verify",
        1.0,
        if ver["status"] == json!("ok") {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));

    // analyze_sdf_channel axis=r marches the radial annular profile directly.
    let spec = ChannelFlowSpec {
        axis: ChannelAxis::R,
        span_mm: Some([6.0, 19.0]),
        stations: 14,
        mass_flow_kg_s: 0.5,
        ..Default::default()
    };
    let chan = analyze_sdf_channel(&a26, &spec).expect("analyze_sdf_channel axis=r must succeed");
    let first = &chan.stations[0];
    let last = &chan.stations[chan.stations.len() - 1];
    r.check(Check::relative(
        "Channel axis=r inlet area A(6) = 2π·6·b",
        2.0 * PI * 6.0 * b,
        first.area_mm2,
        "mm²",
        0.01,
    ));
    r.check(Check::relative(
        "Channel axis=r outlet area A(19) = 2π·19·b",
        2.0 * PI * 19.0 * b,
        last.area_mm2,
        "mm²",
        0.01,
    ));
    r.check(Check::relative(
        "Channel axis=r hydraulic diameter D_h = 2b",
        2.0 * b,
        first.hydraulic_diameter_mm,
        "mm",
        0.01,
    ));
    r.check(Check::absolute(
        "Channel axis=r diffuser pressure recovery (outlet static ≥ inlet, finite)",
        1.0,
        if last.static_pressure_mpa >= first.static_pressure_mpa - 1e-9
            && last.static_pressure_mpa.is_finite()
        {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));

    // Radial fill_* sections are accepted (V74 lifts the planar-only TPMS core limit; see V74/A27).
    let bad = "fieldsmith 1\nname \"radial fill probe\"\nmaterial ti64\nbox blk size=(20, 20, 10) at=(0, 0, 5)\nfill gyroid sheet cell=4.0 skin=1.0 rho=(0.3, 0.7)\nregion w = blk.side\nregion base = blk.bottom\nsupport fix base fixed=xyz\nsystem s nodes=8 span=(2, 9) axis=r {\n  section Fa prop=fill_area mode=solid axis=r\n  state p init=\"1\" scale=1 unit=\"kPa\"\n  residual p eq=\"d_ds(p)\" bc_left=\"p - 1\"\n}\nsolve\n";
    let bad_doc = fsm::parse(bad).expect("radial fill probe parses");
    let bad_problems = bad_doc.validate();
    r.check(Check::absolute(
        "Radial fill_* section accepted by validation (V74 lifts the planar-only TPMS core limit)",
        0.0,
        bad_problems
            .iter()
            .filter(|p| p.contains("radial") && p.contains("fill"))
            .count() as f64,
        "problems",
        0.0,
    ));

    // Planar regression: A23 (axis=z) section extraction is unchanged by the radial extension.
    let a23_raw = read_example("analytic/A23-sdf-venturi-section-and-coupled-1d-flow.fsm");
    let mut srv23 = Server::new();
    let (o23, _) = mcp_tool_call(&mut srv23, 10, "open", json!({"doc": a23_raw}));
    assert!(!o23, "open A23 failed");
    let (s23_err, s23) = mcp_tool_call(
        &mut srv23,
        11,
        "solve",
        json!({"kind":"solve","dofs":14000}),
    );
    assert!(!s23_err, "A23 solve failed: {s23}");
    r.check(Check::relative(
        "Planar regression: A23 axis=z throat area A_flow.min = 16π unchanged",
        16.0 * PI,
        section(&s23, "A_flow")["min"]
            .as_f64()
            .expect("A23 A_flow.min"),
        "mm²",
        0.005,
    ));

    r.section(
        "Summary",
        format!(
            "Radial axis=r sections extract the axisymmetric annular passage A(r)=2πr·b(r), D_h=2b \
             from the meridional void height: A26 inlet A(6)={:.3} mm² (2π·6·4={:.3}), outlet \
             A(19)={:.3} mm², D_h={:.3} mm (=2·4). The 1D radial Darcy–Poiseuille residual converges \
             and the @assert contracts pass verify. analyze_sdf_channel axis=r marches the same \
             annular profile (inlet {:.3} mm², outlet {:.3} mm², D_h {:.3} mm) with radial diffuser \
             pressure recovery (outlet static ≥ inlet as A(r) grows). Radial fill_* sections are accepted (V74 lifts the planar-only TPMS core limit). The planar \
             axis=z path is unchanged (A23 throat area 16π).",
            section(&solve, "A_flow")["entry"].as_f64().unwrap_or(0.0), 2.0*PI*6.0*b,
            section(&solve, "A_flow")["exit"].as_f64().unwrap_or(0.0),
            section(&solve, "D_h")["mean"].as_f64().unwrap_or(0.0),
            first.area_mm2, last.area_mm2, first.hydraulic_diameter_mm,
        ),
    );
    r.section(
        "Limits",
        "The radial model is the axisymmetric annular passage A(r)=2πr·b(r) from the meridional \
             (r,0,z) void height — exact for axisymmetric radial passages, a meridional approximation \
             for non-axisymmetric bodies. It supports area/perimeter/dh/count; the graded-TPMS fill_* \
             core path is extended to axis=r by V74 (A27). The 1D march reuses the shipped Darcy–Weisbach + Gnielinski \
             residuals with the radial A(r)/D_h(r). The planar x/y/z marching-squares path is \
             byte-unchanged. One-sided targets are 0/1 indicators (the V56 convention).",
    );
    r.finish();
}
