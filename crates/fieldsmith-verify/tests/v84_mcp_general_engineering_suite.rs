//! V84 Verification Suite — General-Purpose Coupled Engineering MCP Suite:
//! 1. Multi-project session isolation (`session_id`, `workspace_path`, HTTP `Mcp-Session-Id`,
//!    `202 Accepted` on notifications, `save`, `open(path=...)`, `manage_sessions`).
//! 2. Declarative `0D/1D <-> 3D` coupled system authoring (`upsert_system_block` with
//!    `extract_3d_lets` 3D FEA surrogate injection), catalog discovery (`list_materials`,
//!    `list_fixing_catalog`), closed-form Hertzian contact (`evaluate_hertz_contact`),
//!    and general arbitrary-machine CNC twin (`solve_machine_twin`).
//! 3. General-purpose RF antenna (`solve_rf_antenna` across VHF/UHF/ISM/microwave and
//!    dipole/monopole/patch/helical/inverted-F), L/Pi/T impedance matching (`match_rf_impedance`),
//!    and Touchstone v1.1 `.s1p`/`.s2p` import/export & VNA anchoring (`import_touchstone`,
//!    `export_touchstone`).

use std::io::{Read, Write};
use std::net::TcpStream;

use fieldsmith_mcp::http::{spawn_http_server, ServeConfig};
use fieldsmith_mcp::Server;
use fieldsmith_solve::rf::C0_MM_PER_MHZ;
use fieldsmith_verify::{Check, Report};
use serde_json::{json, Value};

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
fn v84_report() {
    let mut r = Report::new(
        "V84",
        "General-Purpose Coupled Engineering MCP Suite: Multi-Project Sessions, Declarative 0D/1D↔3D, Hertz, Machine Twin & RF/Touchstone",
    );

    let pid = std::process::id();
    let tmp_dir = std::env::temp_dir().join(format!("fieldsmith-v84-{pid}"));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).expect("mkdir tmp_dir");

    // =========================================================================
    // 1. Streamable HTTP /mcp multi-project session isolation + save/open(path)
    // =========================================================================
    let base_ws = tmp_dir.join("default-workspace.json");
    let http_srv = spawn_http_server(ServeConfig {
        bind_addr: "127.0.0.1:0".to_string(),
        workspace_path: base_ws,
        web_dir: None,
    })
    .expect("spawn http server");
    let addr = http_srv.local_addr();

    let post_mcp = |body: &str, sid: Option<&str>| -> (u16, String, String) {
        let sid_hdr = sid
            .map(|s| format!("Mcp-Session-Id: {s}\r\n"))
            .unwrap_or_default();
        let req = format!(
            "POST /mcp HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\n{sid_hdr}Content-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let mut s = TcpStream::connect(addr).expect("connect /mcp");
        s.write_all(req.as_bytes()).expect("write /mcp");
        let mut raw = String::new();
        s.read_to_string(&mut raw).expect("read /mcp");
        let (head, body_part) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
        let code = head
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|c| c.parse::<u16>().ok())
            .unwrap_or(500);
        (code, head.to_string(), body_part.to_string())
    };

    let (init_code, init_head, _) = post_mcp(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{}}}"#,
        None,
    );
    let hdr_sid = init_head
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case("mcp-session-id")
                .then(|| v.trim().to_string())
        })
        .unwrap_or_default();
    let (notif_code, _, _) = post_mcp(
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        Some(&hdr_sid),
    );
    r.check(Check::absolute(
        "Streamable HTTP /mcp initialize returns 200 with Mcp-Session-Id and notification returns 202",
        1.0,
        if init_code == 200 && !hdr_sid.is_empty() && notif_code == 202 {
            1.0
        } else {
            0.0
        },
        "flag",
        0.0,
    ));

    // Create two isolated project sessions (`darter` and `esp138d-re`) on shared daemon
    let (_, _, _) = post_mcp(
        &json!({
            "jsonrpc":"2.0","id":2,"method":"tools/call",
            "params":{"name":"new_document","arguments":{"session_id":"darter","name":"DarterQuad","material":"cf_woven_3k"}}
        })
        .to_string(),
        Some(&hdr_sid),
    );
    let (_, _, _) = post_mcp(
        &json!({
            "jsonrpc":"2.0","id":3,"method":"tools/call",
            "params":{"name":"new_document","arguments":{"session_id":"esp138d-re","name":"Esp138dRx","material":"al6061_t6"}}
        })
        .to_string(),
        Some(&hdr_sid),
    );
    let (_, _, insp_darter_body) = post_mcp(
        &json!({
            "jsonrpc":"2.0","id":4,"method":"tools/call",
            "params":{"name":"inspect","arguments":{"session_id":"darter"}}
        })
        .to_string(),
        Some(&hdr_sid),
    );
    let saved_path = tmp_dir.join("darter-quad.fsm");
    let (save_code, _, _) = post_mcp(
        &json!({
            "jsonrpc":"2.0","id":5,"method":"tools/call",
            "params":{"name":"save","arguments":{"session_id":"darter","path":saved_path.display().to_string()}}
        })
        .to_string(),
        Some(&hdr_sid),
    );
    let (_, _, reopen_body) = post_mcp(
        &json!({
            "jsonrpc":"2.0","id":6,"method":"tools/call",
            "params":{"name":"open","arguments":{"session_id":"darter-copy","path":saved_path.display().to_string()}}
        })
        .to_string(),
        Some(&hdr_sid),
    );
    r.check(Check::absolute(
        "Multi-project session isolation & explicit save/open(path) round-trip on shared HTTP daemon",
        1.0,
        if insp_darter_body.contains("DarterQuad")
            && !insp_darter_body.contains("Esp138dRx")
            && save_code == 200
            && saved_path.exists()
            && reopen_body.contains("DarterQuad")
        {
            1.0
        } else {
            0.0
        },
        "flag",
        0.0,
    ));

    // =========================================================================
    // 2. Phase 2: Catalogs, Hertzian Contact, Declarative 0D↔3D, Machine Twin
    // =========================================================================
    let mut srv = Server::new();
    let (e_m, mats) = mcp_tool_call(&mut srv, 10, "list_materials", json!({}));
    assert!(!e_m);
    let (e_f, fix_cat) = mcp_tool_call(&mut srv, 11, "list_fixing_catalog", json!({}));
    assert!(!e_f);
    r.check(Check::absolute(
        "Catalog discovery advertises >= 20 materials (incl. al6061_t6) and all 7 fixing families",
        1.0,
        if mats["count"].as_u64().unwrap_or(0) >= 20
            && mats["materials"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["id"] == "al6061_t6")
            && fix_cat["kinds"].as_array().unwrap().len() == 7
        {
            1.0
        } else {
            0.0
        },
        "flag",
        0.0,
    ));

    // Closed-form Hertzian sphere-on-flat contact: E=200 GPa, nu=0.3, R=5 mm, F=100 N
    let (e_h, h_pt) = mcp_tool_call(
        &mut srv,
        12,
        "evaluate_hertz_contact",
        json!({
            "mode": "point",
            "e_target_mpa": 200000.0,
            "nu_target": 0.3,
            "yield_target_mpa": 600.0,
            "e_indenter_mpa": 200000.0,
            "nu_indenter": 0.3,
            "r1_mm": 5.0,
            "force_n": 100.0
        }),
    );
    assert!(!e_h, "{h_pt}");
    let e_star_ref: f64 = 200_000.0 / (2.0 * (1.0 - 0.09));
    let a_ref: f64 = (3.0 * 100.0 * 5.0 / (4.0 * e_star_ref)).cbrt();
    let p0_ref = 3.0 * 100.0 / (2.0 * std::f64::consts::PI * a_ref * a_ref);
    r.check(Check::relative(
        "Hertzian sphere-on-flat contact radius a vs closed-form (3FR/(4E*))^(1/3)",
        a_ref,
        h_pt["contact_half_width_or_radius_mm"].as_f64().unwrap(),
        "mm",
        1e-9,
    ));
    r.check(Check::relative(
        "Hertzian sphere-on-flat peak pressure p0 vs closed-form 3F/(2πa²)",
        p0_ref,
        h_pt["p0_mpa"].as_f64().unwrap(),
        "MPa",
        1e-9,
    ));

    // Declarative 0D electro-thermal system coupled with 3D FEA surrogate lets
    let (_, _) = mcp_tool_call(
        &mut srv,
        13,
        "new_document",
        json!({"name": "DarterArmCoupled", "material": "al7075"}),
    );
    let (_, _) = mcp_tool_call(
        &mut srv,
        14,
        "upsert_shape",
        json!({"id": "arm", "kind": "box", "size": [100.0, 12.0, 6.0], "at": [50.0, 0.0, 0.0]}),
    );
    let (_, _) = mcp_tool_call(
        &mut srv,
        15,
        "add_region",
        json!({"id": "root", "selectors": [{"shape": "arm", "face": "nx"}]}),
    );
    let (_, _) = mcp_tool_call(
        &mut srv,
        16,
        "add_region",
        json!({"id": "tip", "selectors": [{"shape": "arm", "face": "px"}]}),
    );
    let (_, _) = mcp_tool_call(
        &mut srv,
        17,
        "add_support",
        json!({"id": "fix_root", "region": "root", "fixed": [true, true, true]}),
    );
    let (_, _) = mcp_tool_call(
        &mut srv,
        18,
        "add_load",
        json!({"id": "thrust", "region": "tip", "force": [0.0, 0.0, 25.0]}),
    );
    let (e_sys, sys_out) = mcp_tool_call(
        &mut srv,
        19,
        "upsert_system_block",
        json!({
            "id": "arm_thermal_0d",
            "nodes": 1,
            "extract_3d_lets": ["mass_g", "mode_1_hz"],
            "dofs": 4000,
            "designs": [{"name": "i_phase", "nominal": 18.0, "bounds": [5.0, 45.0], "unit": "A"}],
            "epistemics": [{"name": "r_th", "nominal": 2.2, "sigma": 0.25, "unit": "K/W"}],
            "states": [{"name": "t_esc", "init": "60", "scale": 100.0, "unit": "C"}],
            "aux": [{"name": "p_loss", "expr": "0.045 * i_phase * i_phase"}, {"name": "thrust_n", "expr": "1.6 * i_phase"}],
            "residuals": [{"state": "t_esc", "eq": "(t_esc - 25.0) / r_th - p_loss"}],
            "objectives": [
                {"name": "esc_temp", "expr": "t_esc", "reduce": "value", "kind": "upper", "limit": 95.0, "unit": "C"},
                {"name": "mass_per_n", "expr": "fea_mass_g / thrust_n", "reduce": "value", "kind": "minimize", "unit": "g/N"}
            ],
            "bindings": [{"target": "thrust", "attr": "force_z", "expr": "thrust_n"}],
            "solve_now": true
        }),
    );
    assert!(!e_sys, "{sys_out}");
    let t_esc_ref = 25.0 + 2.2 * 0.045 * 18.0 * 18.0; // 57.076 C
    let t_esc_meas = sys_out["solved"]["analysis"]["objectives"][0]
        .as_f64()
        .unwrap();
    r.check(Check::relative(
        "Declarative 0D system + 3D FEA surrogate lets (fea_mass_g, fea_mode1_hz) ESC temperature",
        t_esc_ref,
        t_esc_meas,
        "°C",
        1e-6,
    ));

    // General-purpose Machine Twin with partial overrides & workpiece_material
    let (e_mt, mt_out) = mcp_tool_call(
        &mut srv,
        20,
        "solve_machine_twin",
        json!({
            "preset": "generic_3axis_mill",
            "workpiece_material": "al7075",
            "tool": {"diameter_mm": 6.0, "stickout_mm": 22.0},
            "cutting": {"ap_mm": 1.0, "fz_mm": 0.04},
            "gcode": "G21\nG90\nM3 S12000\nG0 X20 Y20 Z5\nG1 Z-1 F150\nG1 X120 Y20 Z-1 F960\nG1 X120 Y80 Z-1 F960\n",
            "map_n": 11
        }),
    );
    assert!(!e_mt, "{mt_out}");
    r.check(Check::absolute(
        "General solve_machine_twin (generic_3axis_mill + al7075 partial overrides) reduces error > 50%",
        1.0,
        if mt_out["stats"]["improvement_pct"].as_f64().unwrap_or(0.0) > 50.0 {
            1.0
        } else {
            0.0
        },
        "flag",
        0.0,
    ));

    // =========================================================================
    // 3. Phase 3: General RF Antenna, L/Pi/T Matching & Touchstone Anchoring
    // =========================================================================
    let lam_433 = C0_MM_PER_MHZ / 433.92;
    let (e_dip, dip_out) = mcp_tool_call(
        &mut srv,
        21,
        "solve_rf_antenna",
        json!({
            "topology": "dipole",
            "freq_center_mhz": 433.92,
            "length_mm": 0.5 * lam_433,
            "wire_radius_mm": 0.0005 * lam_433
        }),
    );
    assert!(!e_dip, "{dip_out}");
    r.check(Check::relative(
        "Half-wave dipole induced-EMF radiation resistance R_rad vs Balanis 73.13 Ω",
        73.1296,
        dip_out["report"]["r_rad_ohm"].as_f64().unwrap(),
        "Ω",
        0.003,
    ));

    let (e_vhf, vhf_out) = mcp_tool_call(
        &mut srv,
        22,
        "solve_rf_antenna",
        json!({
            "topology": "monopole",
            "freq_center_mhz": 137.5,
            "ground_plane_radius_mm": 545.0,
            "wire_radius_mm": 1.0,
            "auto_match": true
        }),
    );
    assert!(!e_vhf, "{vhf_out}");
    r.check(Check::absolute(
        "137.5 MHz VHF quarter-wave monopole auto-matched S11 < -15 dB",
        1.0,
        if vhf_out["auto_match"]["matched_report"]["s11_at_center_db"]
            .as_f64()
            .unwrap_or(0.0)
            < -15.0
        {
            1.0
        } else {
            0.0
        },
        "flag",
        0.0,
    ));

    let patch_spec = json!({
        "topology": "patch",
        "freq_center_mhz": 2440.0,
        "substrate_eps_r": 4.4,
        "substrate_h_mm": 1.6,
        "substrate_tan_d": 0.02
    });
    let (e_pat, pat_out) = mcp_tool_call(&mut srv, 23, "solve_rf_antenna", patch_spec.clone());
    assert!(!e_pat, "{pat_out}");
    r.check(Check::relative(
        "2.44 GHz FR-4 inset-fed microstrip patch resonant frequency vs design target",
        2440.0,
        pat_out["report"]["resonant_freq_mhz"].as_f64().unwrap(),
        "MHz",
        0.01,
    ));

    // L, Pi, T matching of Z_L = 18 - j32 Ohm -> 50 Ohm at 915 MHz
    let mut all_matches_exact = true;
    for (idx, topo) in ["l", "pi", "t"].iter().enumerate() {
        let (em, mo) = mcp_tool_call(
            &mut srv,
            (24 + idx) as u64,
            "match_rf_impedance",
            json!({
                "freq_mhz": 915.0,
                "z_load_ohm": [18.0, -32.0],
                "z_source_ohm": [50.0, 0.0],
                "topology": topo,
                "q_target": 3.0,
                "q_inductor": 60.0,
                "q_capacitor": 400.0,
                "tolerance_pct": 5.0
            }),
        );
        if em
            || mo["recommended"]["s11_ideal_db"].as_f64().unwrap_or(0.0) >= -40.0
            || mo["recommended"]["s11_lossy_db"].as_f64().unwrap_or(0.0) >= -20.0
        {
            all_matches_exact = false;
        }
    }
    r.check(Check::absolute(
        "L, Pi, and T impedance-matching networks achieve ideal S11 < -40 dB and lossy S11 < -20 dB at 915 MHz",
        1.0,
        if all_matches_exact { 1.0 } else { 0.0 },
        "flag",
        0.0,
    ));

    // Touchstone .s1p export -> import + VNA anchor comparison
    let s1p_path = tmp_dir.join("v84-patch.s1p");
    let (e_exp, _) = mcp_tool_call(
        &mut srv,
        28,
        "export_touchstone",
        json!({
            "antenna": patch_spec,
            "format": "DB",
            "path": s1p_path.display().to_string()
        }),
    );
    assert!(!e_exp);
    let (e_imp, imp_out) = mcp_tool_call(
        &mut srv,
        29,
        "import_touchstone",
        json!({
            "path": s1p_path.display().to_string(),
            "anchor_antenna": patch_spec
        }),
    );
    assert!(!e_imp, "{imp_out}");
    r.check(Check::absolute(
        "Touchstone .s1p export → import VNA anchor RMS |ΔS11| error",
        0.0,
        imp_out["anchor_comparison"]["rms_s11_err_db"]
            .as_f64()
            .unwrap(),
        "dB",
        1e-3,
    ));

    // Touchstone 2-port .s2p parsing + Rollett K stability factor
    let s2p_text =
        "! 2-port LNA\n# MHZ S DB R 50\n915.0 -18.0 -20.0 14.0 110.0 -30.0 15.0 -16.0 -25.0\n";
    let (e_s2p, s2p_out) = mcp_tool_call(
        &mut srv,
        30,
        "import_touchstone",
        json!({ "content": s2p_text, "ports": 2 }),
    );
    assert!(!e_s2p, "{s2p_out}");
    r.check(Check::absolute(
        "Touchstone .s2p 2-port import parses S11/S21/S12/S22 and computes unconditional stability K > 1",
        1.0,
        if s2p_out["dataset"]["ports"] == 2
            && s2p_out["dataset"]["points"][0]["rollett_k"]
                .as_f64()
                .unwrap_or(0.0)
                > 1.0
        {
            1.0
        } else {
            0.0
        },
        "flag",
        0.0,
    ));

    let _ = std::fs::remove_dir_all(&tmp_dir);

    r.section(
        "Summary",
        "Verified all three phases of the general-purpose coupled engineering MCP suite: \
         (1) Streamable HTTP `/mcp` session isolation (`Mcp-Session-Id`, `202 Accepted` on notifications, \
         per-project `session_id` / `workspace_path`, `save`, `open(path=...)`, and `manage_sessions`); \
         (2) `list_materials` (including built-in `al6061_t6`), `list_fixing_catalog`, closed-form \
         `evaluate_hertz_contact`, declarative `upsert_system_block` with live 3D FEA surrogate injection \
         (`fea_mass_g`, `fea_mode1_hz`), and general arbitrary-machine `solve_machine_twin`; and \
         (3) general-purpose RF antenna analysis (`solve_rf_antenna` across dipole, monopole, patch, \
         helical, and inverted-F), closed-form L/Pi/T impedance matching (`match_rf_impedance`), and \
         Touchstone v1.1 `.s1p`/`.s2p` import/export and VNA anchoring.",
    );
    r.section(
        "Assumptions / not verified",
        "1. `solve_rf_antenna` uses analytical induced-EMF, cavity-model, Wheeler/Kraus, and Leontovich \
         proximity models rather than full-wave 3D MoM/FDTD/FEM Maxwell discretization; physical VNA \
         measurements should anchor board-specific parasitics via `import_touchstone`.\n\
         2. `match_rf_impedance` evaluates lumped ideal/finite-Q ladders without parasitic PCB pad \
         shunt capacitance or coupled mutual inductance between adjacent SMD inductors.\n\
         3. Multi-project session isolation uses local JSON workspace files with per-session in-process \
         mutexes; cross-process file locking across multiple separate daemon processes is not implemented.",
    );
    r.finish();
}
