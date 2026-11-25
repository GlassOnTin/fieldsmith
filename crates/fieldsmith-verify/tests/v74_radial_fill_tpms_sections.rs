//! V74 Verification Suite: radial-axis (`r`) graded-TPMS `fill_*` core sections. Extends the V72
//! radial annular passage model to the porous-core path: the lattice fills the solid body interior
//! (the f<0 meridional region), so A_core(r) = 2πr·(b − 2·skin) and the homogenised gyroid properties
//! (fill_rho/porosity, K, D_cell, a_wet) follow the sheet-law calibration at the graded density. The
//! planar x/y/z fill path is byte-unchanged (Pillar II item 2 residual; lifts V72's planar-only limit).

use fieldsmith_core::porous_hx::{local_porous_props, tpms_cell_law};
use fieldsmith_doc::{fsm, Family, FillMode};
use fieldsmith_field::lattice::calibration;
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

fn sec_entry(solve: &Value, name: &str) -> f64 {
    section(solve, name)["entry"]
        .as_f64()
        .unwrap_or_else(|| panic!("{name}.entry"))
}

/// Mirror of the core's `smooth_max` (declarative_system.rs) so the independent homogenisation
/// recompute applies the same min-wall floor as the engine.
fn smooth_max(a: f64, b: f64, eps: f64) -> f64 {
    let d = a - b;
    0.5 * (a + b + (d * d + eps * eps).sqrt())
}

/// Emit `docs/verification/V74.md`. One-sided targets are 0/1 indicators (the V56 convention).
#[test]
fn v74_report() {
    let mut r = Report::new(
        "V74",
        "Radial-Axis (r) Graded-TPMS fill_* Core Sections A_core(r)=2πr·(b−2·skin) Feeding the 1D Darcy Residual",
    );

    let a27_raw = read_example("analytic/A27-radial-tpms-core-sections.fsm");
    let a27 = fsm::parse(&a27_raw).expect("A27 radial-TPMS-core doc must parse");
    let problems = a27.validate();
    r.check(Check::absolute(
        "A27 radial axis=r fill_* sections parse and validate (V72 planar-only limit lifted)",
        0.0,
        problems.len() as f64,
        "problems",
        0.0,
    ));

    let mut srv = Server::new();
    let (open_err, open) = mcp_tool_call(&mut srv, 1, "open", json!({"doc": a27_raw}));
    assert!(!open_err, "open A27 failed: {open}");
    let (solve_err, solve) =
        mcp_tool_call(&mut srv, 2, "solve", json!({"kind":"solve","dofs":12000}));
    assert!(!solve_err, "MCP A27 solve failed: {solve}");

    // Annular TPMS core area: gap b=4 mm, skin=1 mm inset on both meridional faces → core height 2 mm.
    let b = 4.0_f64;
    let skin = 1.0_f64;
    let core_h = b - 2.0 * skin;
    r.check(Check::relative(
        "Radial inlet TPMS core area A_core(6) = 2π·6·(b−2·skin)",
        2.0 * PI * 6.0 * core_h,
        sec_entry(&solve, "A_core"),
        "mm²",
        0.01,
    ));
    r.check(Check::relative(
        "Radial outlet TPMS core area A_core(19) = 2π·19·(b−2·skin)",
        2.0 * PI * 19.0 * core_h,
        section(&solve, "A_core")["exit"]
            .as_f64()
            .expect("A_core.exit"),
        "mm²",
        0.01,
    ));
    r.check(Check::relative(
        "Radial mean TPMS core area = 2π·12.5·(b−2·skin) (linear in r)",
        2.0 * PI * 12.5 * core_h,
        section(&solve, "A_core")["mean"]
            .as_f64()
            .expect("A_core.mean"),
        "mm²",
        0.01,
    ));

    // Independent homogenisation recompute at the inlet grading (r=6 → t_grade=0 → ρ_target=0.3,
    // cell=4 mm, min_wall=0.3 mm), via the public sheet-law calibration + porous-props API.
    let rho_target = 0.3_f64;
    let a_mm = 4.0_f64;
    let min_wall = 0.3_f64;
    let cal = calibration(Family::Gyroid, FillMode::Sheet);
    let w0 = smooth_max(cal.param_for(rho_target, a_mm), min_wall, 1e-4);
    let rho_rev = cal.rho_for(w0, a_mm);
    let law = tpms_cell_law(Family::Gyroid);
    let props = local_porous_props(law, FillMode::Sheet, rho_rev, a_mm, w0);
    r.check(Check::relative(
        "Radial inlet fill_rho matches independent gyroid sheet homogenisation",
        1.0 - props.porosity,
        sec_entry(&solve, "Rho_core"),
        "-",
        1e-6,
    ));
    r.check(Check::relative(
        "Radial inlet fill_perm matches independent homogenisation (K·1e6 mm²)",
        props.permeability_m2 * 1e6,
        sec_entry(&solve, "K_perm"),
        "mm²",
        1e-6,
    ));
    r.check(Check::relative(
        "Radial inlet fill_dh matches independent homogenisation (D_h·1e3 mm)",
        props.hydraulic_diam_m * 1e3,
        sec_entry(&solve, "D_cell"),
        "mm",
        1e-6,
    ));
    r.check(Check::relative(
        "Radial inlet fill_awet matches independent homogenisation (s_wet·1e-3 /mm)",
        props.wetted_area_per_m * 1e-3,
        sec_entry(&solve, "a_wet"),
        "1/mm",
        1e-6,
    ));

    // Consistency + physical positivity + grading direction.
    let rho_in = sec_entry(&solve, "Rho_core");
    let phi_in = sec_entry(&solve, "Phi_core");
    r.check(Check::absolute(
        "fill_rho + fill_porosity = 1 at inlet (consistency)",
        1.0,
        rho_in + phi_in,
        "-",
        1e-9,
    ));
    let rho_out = section(&solve, "Rho_core")["exit"]
        .as_f64()
        .expect("Rho_core.exit");
    r.check(Check::absolute(
        "fill_rho rises along r as the lattice densifies (ρ 0.3→0.7 grading)",
        1.0,
        if rho_out > rho_in + 1e-6 { 1.0 } else { 0.0 },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "Radial core permeability K, hydraulic diameter D_cell, wetted area a_wet all positive",
        1.0,
        if sec_entry(&solve, "K_perm") > 0.0
            && sec_entry(&solve, "D_cell") > 0.0
            && sec_entry(&solve, "a_wet") > 0.0
        {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));

    let (ver_err, ver) = mcp_tool_call(&mut srv, 3, "verify", json!({"dofs":12000}));
    assert!(!ver_err, "A27 verify failed: {ver}");
    r.check(Check::absolute(
        "A27 radial @assert contracts (A_core entry/exit, fill_rho, K, Δp) pass verify",
        1.0,
        if ver["status"] == json!("ok") {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));

    // The V72 planar-only rejection is lifted: a radial fill_* probe now validates clean.
    let probe = "fieldsmith 1\nname \"radial fill probe\"\nmaterial ti64\nbox blk size=(20, 20, 10) at=(0, 0, 5)\nfill gyroid sheet cell=4.0 skin=1.0 rho=(0.3, 0.7)\nregion w = blk.side\nregion base = blk.bottom\nsupport fix base fixed=xyz\nsystem s nodes=8 span=(2, 9) axis=r {\n  section Fa prop=fill_area mode=solid axis=r\n  state p init=\"1\" scale=1 unit=\"kPa\"\n  residual p eq=\"d_ds(p)\" bc_left=\"p - 1\"\n}\nsolve\n";
    let probe_doc = fsm::parse(probe).expect("radial fill probe parses");
    let probe_problems = probe_doc.validate();
    r.check(Check::absolute(
        "Radial fill_* section now accepted by validation (V74 lifts V72 planar-only limit)",
        0.0,
        probe_problems
            .iter()
            .filter(|p| p.contains("radial") && p.contains("fill"))
            .count() as f64,
        "problems",
        0.0,
    ));

    // Planar regression: T27 (axis=z) graded-TPMS fill_* core extraction is unchanged.
    let t27_raw = read_example("tutorials/T27-sdf-coupled-regenerative-cooling-jacket.fsm");
    let mut srv27 = Server::new();
    let (o27, _) = mcp_tool_call(&mut srv27, 10, "open", json!({"doc": t27_raw}));
    assert!(!o27, "open T27 failed");
    let (s27_err, s27) = mcp_tool_call(
        &mut srv27,
        11,
        "solve",
        json!({"kind":"solve","dofs":16000}),
    );
    assert!(!s27_err, "T27 solve failed: {s27}");
    r.check(Check::absolute(
        "Planar regression: T27 axis=z gyroid core A_core.mean ≥ 400 mm² (shipped contract)",
        1.0,
        if section(&s27, "A_core")["mean"].as_f64().unwrap_or(0.0) >= 400.0 {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "Planar regression: T27 axis=z rib-widened core A_core.max ≥ 520 mm² (shipped contract)",
        1.0,
        if section(&s27, "A_core")["max"].as_f64().unwrap_or(0.0) >= 520.0 {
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
            "Radial axis=r fill_* sections extract the graded-TPMS core filling the solid annulus \
             interior: A_core(r)=2πr·(b−2·skin) with b=4 mm, skin=1 mm → inlet A_core(6)={:.3} mm² \
             (2π·6·2={:.3}), outlet A_core(19)={:.3} mm², mean {:.3} mm². The homogenised gyroid \
             properties at the inlet grading match an independent sheet-law calibration recompute \
             (fill_rho={:.4}, K={:.4} mm², D_cell={:.4} mm, a_wet={:.4} /mm) to 1e-6; fill_rho+φ=1, \
             fill_rho rises along r, and K/D_cell/a_wet stay positive. The 1D radial Darcy residual \
             converges and the @assert contracts pass verify. The V72 planar-only fill rejection is \
             lifted (radial fill_* validates clean). The planar axis=z fill path is unchanged \
             (T27 A_core.mean {:.1} mm², max {:.1} mm²).",
            sec_entry(&solve, "A_core"), 2.0*PI*6.0*core_h,
            section(&solve, "A_core")["exit"].as_f64().unwrap_or(0.0),
            section(&solve, "A_core")["mean"].as_f64().unwrap_or(0.0),
            rho_in, sec_entry(&solve, "K_perm"), sec_entry(&solve, "D_cell"), sec_entry(&solve, "a_wet"),
            section(&s27, "A_core")["mean"].as_f64().unwrap_or(0.0),
            section(&s27, "A_core")["max"].as_f64().unwrap_or(0.0),
        ),
    );
    r.section(
        "Limits",
        "The radial core model is the axisymmetric annulus A_core(r)=2πr·(b−2·skin) from the meridional \
             (r,0,z) solid-body height — exact for axisymmetric radial cores, a meridional approximation \
             for non-axisymmetric bodies. The skin/erode inset is applied on both meridional faces; the \
             homogenised properties reuse the shipped sheet/network calibration + local_porous_props at the \
             graded relative density and cell size (no new porous law). The 1D march reuses the shipped \
             Darcy residual with the radial A_core(r)/K(r). The planar x/y/z marching-squares fill path is \
             byte-unchanged. One-sided targets are 0/1 indicators (the V56 convention).",
    );
    r.finish();
}
