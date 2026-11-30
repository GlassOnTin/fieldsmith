//! Protocol and tool round-trip tests for the MCP stdio server (M15 slice 2). Each test
//! drives the real binary over real stdio so framing (newline-delimited JSON-RPC, one
//! reply line per request, nothing for notifications) is exercised, not just the
//! message shapes. The same-result claims against the API envelope are pinned in the
//! verify crate's V22 golden; a light structural tie lives here too so a local failure
//! reads locally.

use fieldsmith_api::b64;
use fieldsmith_core::fsmz;
use fieldsmith_doc::fsm;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};

const BRACKET: &str = include_str!("../../../examples/bracket.fsm");

struct Client {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<std::process::ChildStdout>,
}

impl Client {
    fn spawn() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_fieldsmith-mcp"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn fieldsmith-mcp");
        let stdin = child.stdin.take().expect("child stdin");
        let stdout = child.stdout.take().expect("child stdout");
        Client {
            child,
            stdin,
            stdout: BufReader::new(stdout),
        }
    }

    /// One request or notification line in.
    fn send(&mut self, msg: &Value) {
        self.stdin
            .write_all((msg.to_string() + "\n").as_bytes())
            .expect("write request");
        self.stdin.flush().expect("flush request");
    }

    /// One JSON-RPC request that expects a reply, and the reply read back.
    fn ask(&mut self, id: u32, method: &str, params: Value) -> Value {
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        self.next_reply()
    }

    fn next_reply(&mut self) -> Value {
        let mut line = String::new();
        self.stdout.read_line(&mut line).expect("read reply line");
        serde_json::from_str(line.trim()).expect("reply is one JSON object")
    }

    /// Call a tool by name and return the parsed payload of its first text content.
    /// Panics when the result carries `isError` — the error-path tests read their
    /// results directly.
    fn tool_ok(&mut self, id: u32, name: &str, args: Value) -> Value {
        self.send(&json!({
            "jsonrpc": "2.0", "id": id,
            "method": "tools/call",
            "params": {"name": name, "arguments": args},
        }));
        let reply = self.next_reply();
        let result = &reply["result"];
        assert_ne!(
            result["isError"].as_bool(),
            Some(true),
            "tool {name} failed: {result}"
        );
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap())
            .unwrap_or_else(|_| result["content"][0]["text"].as_str().expect("text").into())
    }

    fn initialize(&mut self) -> Value {
        self.ask(1, "initialize", json!({"capabilities": {}}))
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The canonical handshake: protocol version, tool capability, server info.
#[test]
fn initialize_replies_with_the_protocol_version_and_server_info() {
    let mut c = Client::spawn();
    let reply = c.initialize();
    assert_eq!(reply["result"]["protocolVersion"], "2024-11-05");
    assert_eq!(reply["result"]["serverInfo"]["name"], "fieldsmith-mcp");
    assert!(reply["result"]["serverInfo"]["version"].is_string());
    assert!(reply["result"]["capabilities"]["tools"].is_object());
}

/// The catalogue is a real array of the ten names (MCP tools/list — a list of tool
/// objects, not a string of JSON).
#[test]
fn tools_list_is_an_array_of_the_ten_tools() {
    let mut c = Client::spawn();
    c.initialize();
    let reply = c.ask(2, "tools/list", json!({}));
    let tools = reply["result"]["tools"].as_array().expect("tools array");
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        vec![
            "open",
            "save",
            "manage_sessions",
            "new_document",
            "inspect",
            "list_shapes",
            "upsert_shape",
            "insert_fixing",
            "reconfigure_fixing",
            "evaluate_fixing",
            "apply_clinching",
            "evaluate_clinching",
            "solve_sketch",
            "upsert_sketch",
            "apply_sketch_feature",
            "apply_doc_command",
            "delete_entity",
            "add_region",
            "add_support",
            "add_contact",
            "add_load",
            "add_temperature",
            "add_convection",
            "add_heatflux",
            "set_material",
            "list_materials",
            "list_fixing_catalog",
            "evaluate_hertz_contact",
            "upsert_custom_material",
            "upsert_system_block",
            "set_let",
            "set_fill",
            "set_hx",
            "set_build",
            "upsert_assert",
            "delete_assert",
            "upsert_uncertainty",
            "delete_uncertainty",
            "upsert_observe",
            "delete_observe",
            "doc_text",
            "solve",
            "transient_solve",
            "verify",
            "sensitivity",
            "uq",
            "calibrate",
            "optimise",
            "analyze_sdf_channel",
            "export",
            "list_coupled_systems",
            "solve_coupled_system",
            "optimise_coupled_system",
            "solve_drone_antenna",
            "optimise_drone_antenna",
            "solve_rf_antenna",
            "match_rf_impedance",
            "import_touchstone",
            "export_touchstone",
            "solve_machine_twin",
            "discover_compute_peers",
            "connect_compute_peer",
            "disconnect_compute_peer",
        ]
    );
    for t in tools {
        assert!(t["inputSchema"].is_object());
        assert!(t["description"].is_string());
    }
}

/// Unparseable bytes: -32700 with a null id.
#[test]
fn malformed_json_is_a_parse_error_with_null_id() {
    let mut c = Client::spawn();
    c.stdin.write_all(b"definitely not json\n").unwrap();
    c.stdin.flush().unwrap();
    let reply = c.next_reply();
    assert_eq!(reply["error"]["code"], -32700);
    assert!(reply["id"].is_null());
}

/// A method the server does not speak: -32601.
#[test]
fn unknown_method_is_method_not_found() {
    let mut c = Client::spawn();
    c.initialize();
    let reply = c.ask(9, "no/such/method", json!({}));
    assert_eq!(reply["error"]["code"], -32601);
    assert_eq!(reply["id"], 9);
}

/// A notification gets NO reply: after the silence there is exactly one line pending,
/// and it belongs to the following ping (both already sent) — framing in order.
#[test]
fn notification_produces_no_reply_and_the_next_request_still_works() {
    let mut c = Client::spawn();
    c.initialize();
    c.send(&json!({"jsonrpc": "2.0", "method": "notifications/foo"}));
    c.send(&json!({"jsonrpc": "2.0", "method": "notifications/bar"}));
    let reply = c.ask(7, "ping", json!({}));
    assert!(reply["result"].is_object());
    assert_eq!(reply["id"], 7);
}

/// tools/call for a name outside the catalogue: a tool answer with isError, not a
/// protocol error.
#[test]
fn unknown_tool_is_an_is_error_result() {
    let mut c = Client::spawn();
    c.initialize();
    c.send(&json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call",
                   "params": {"name": "no_such"} }));
    let reply = c.next_reply();
    assert_eq!(reply["result"]["isError"], true);
    assert!(reply["error"].is_null());
    assert!(reply["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("no_such"));
}

/// Bad params on a method the server speaks: -32602.
#[test]
fn tools_call_without_a_name_is_invalid_params() {
    let mut c = Client::spawn();
    c.initialize();
    let reply = c.ask(4, "tools/call", json!({}));
    assert_eq!(reply["error"]["code"], -32602);
}

#[test]
fn tool_on_a_closed_session_is_an_is_error_answer() {
    let mut c = Client::spawn();
    c.initialize();
    c.send(&json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call",
                   "params": {"name": "solve", "arguments": {"kind": "solve", "dofs": 15000}} }));
    let reply = c.next_reply();
    assert_eq!(reply["result"]["isError"], true);
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("no document open"), "got: {text}");
    assert!(text.contains("open"));
}

/// The editor loop: open, add a region from a real face name, hang a support and a load
/// on it (fresh ids assigned server-side), read a .fsm print back that contains them,
/// and answer a solve question whose result ties the one-shot API's (element counts are
/// mesh-deterministic; only timing leaves move).
#[test]
fn open_edit_doc_text_solve_round_trip() {
    let mut c = Client::spawn();
    c.initialize();
    let opened = c.tool_ok(10, "open", json!({"doc": BRACKET}));
    assert_eq!(opened["name"], "Bracket");
    assert_eq!(opened["shapes"], 5);
    assert_eq!(opened["problems"], json!([]));

    // Box faces are named by axis (px..nz); `top`/`bottom`/`side` are the cylinder cap /
    // wall carriers, and a box-face support must sit on an axis plane (measured: base.nz
    // matches, base.bottom matches nothing and the engine refuses it — regions.rs's
    // carrier contract).
    let added = c.tool_ok(
        11,
        "add_region",
        json!({"selectors": [{"shape": "base", "face": "nz"}]}),
    );
    let region_id = added["added"].as_str().unwrap().to_string();
    assert!(region_id.starts_with("region"));

    c.tool_ok(
        12,
        "add_support",
        json!({"region": region_id.clone(), "fixed": [true, true, true]}),
    );
    c.tool_ok(
        13,
        "add_load",
        json!({"region": region_id, "kind": {"type": "force", "vector": [0, 0, -100]}}),
    );

    let text = c.tool_ok(14, "doc_text", json!({}))["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        text.contains(&region_id),
        "print must carry the added region"
    );
    assert!(
        text.contains("force=(0, 0, 100") || text.contains("force=(0, 0, -100"),
        "print must carry the added load"
    );

    let envelope: Value = c.tool_ok(15, "solve", json!({"kind": "solve", "dofs": 15000}));
    assert_eq!(envelope["status"], "ok");
    assert_eq!(envelope["name"], "Bracket");
    let prov = &envelope["single"]["provenance"];
    assert_eq!(prov["elements"], json!(3729));
    assert_eq!(prov["nodes"], json!(6744));
    assert_eq!(prov["dofs"], json!(20232));
}

/// `isError` mirrors the one-shot's exit code: a processing error (status error — here
/// a support region the coarse mesh cannot host) is a failed tool call whose message IS
/// the engine's error envelope; a refusal (the declared tolerance no rung can meet) is
/// an answer — exit 0 at the one-shot — and must NOT be marked isError.
#[test]
fn is_error_mirrors_the_cli_exit_code_and_refusals_are_answers() {
    let mut c = Client::spawn();
    c.initialize();
    c.tool_ok(20, "open", json!({"doc": BRACKET}));

    c.send(&json!({"jsonrpc": "2.0", "id": 21, "method": "tools/call",
                   "params": {"name": "solve", "arguments": {"kind": "solve", "dofs": 1500}} }));
    let reply = c.next_reply();
    assert_eq!(reply["result"]["isError"], true);
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    let envelope: Value = serde_json::from_str(text).expect("the envelope IS the message");
    assert_eq!(envelope["status"], "error");
    assert!(
        envelope["error"].as_str().unwrap().contains("mount"),
        "got: {text}"
    );

    c.send(&json!({"jsonrpc": "2.0", "id": 22, "method": "tools/call",
                   "params": {"name": "solve",
                              "arguments": {"kind": "ladder", "rungs": [30000, 120000],
                                            "tolerance": "deflection:0.000001mm"}} }));
    let reply = c.next_reply();
    assert_ne!(
        reply["result"].get("isError").and_then(Value::as_bool),
        Some(true),
        "refusals are answers: {:?}",
        reply["result"]
    );
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    let envelope: Value = serde_json::from_str(text).expect("the refusal envelope");
    assert_eq!(envelope["status"], "refusal");
    assert!(
        envelope
            .get("outcome")
            .map(|o| o["refusal"].is_string())
            .unwrap_or(false),
        "got: {text}"
    );
}

/// open over base64 .fsmz — the form a worker job carries — loads the same document.
#[test]
fn open_accepts_a_docz_state_and_sees_the_same_document() {
    let doc = fsm::parse(BRACKET).expect("fixture parses");
    let bytes = fsmz::save(&doc).expect("save fsmz");
    let docz = b64::encode(&bytes);

    let mut c = Client::spawn();
    c.initialize();
    let opened = c.tool_ok(30, "open", json!({"docz": docz}));
    assert_eq!(opened["name"], "Bracket");
    let envelope: Value = c.tool_ok(31, "solve", json!({"kind": "solve", "dofs": 15000}));
    assert_eq!(envelope["status"], "ok");
}

/// The export core through the tool: facts plus STL bytes whose triangle count matches
/// the facts, no file written anywhere.
#[test]
fn export_returns_facts_and_stl_bytes_that_agree() {
    let mut c = Client::spawn();
    c.initialize();
    c.tool_ok(40, "open", json!({"doc": BRACKET}));
    let result: Value = c.tool_ok(41, "export", json!({"h": 0.5, "stl": true}));
    let facts = &result["facts"];
    assert_eq!(facts["name"], "Bracket");
    assert_eq!(facts["h"], json!(0.5));
    assert!(facts["verts"].as_u64().unwrap() > 0);
    let tris = facts["tris"].as_u64().unwrap();
    let defects = &facts["defects"];
    // h 0.5 uniform dc over this solid has closed, manifold, oriented triangles.
    assert_eq!(defects["open_edges"], json!(0));
    assert_eq!(defects["orientation_defects"], json!(0));

    let stl = b64::decode(result["stl_b64"].as_str().unwrap()).expect("stl b64");
    let count = u32::from_le_bytes([stl[80], stl[81], stl[82], stl[83]]) as u64;
    assert_eq!(count, tris, "STL triangle count ties the facts");
    assert_eq!(
        stl.len(),
        (84 + 50 * tris) as usize,
        "binary STL is exactly 84 + 50/tri bytes"
    );
}

/// inspect reports the whole setup — including the dangling-edit problem list that
/// `validate` names and the loaded-document's grid state.
#[test]
fn inspect_reports_setup_validate_problems_and_missing_grids() {
    let mut c = Client::spawn();
    c.initialize();
    c.tool_ok(50, "open", json!({"doc": BRACKET}));
    let info = c.tool_ok(51, "inspect", json!({}));
    assert_eq!(info["material"], "petg");
    assert_eq!(info["regions"].as_array().unwrap().len(), 2);
    assert_eq!(info["supports"].as_array().unwrap().len(), 1);
    assert_eq!(info["missing_grids"], json!([]));
    assert_eq!(info["problems"], json!([]));

    // A support referencing no region makes validate speak through inspect.
    c.tool_ok(
        52,
        "add_support",
        json!({"region": "nowhere", "fixed": [true, false, false]}),
    );
    let info = c.tool_ok(53, "inspect", json!({}));
    let problems: Vec<String> = info["problems"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p.as_str().unwrap().into())
        .collect();
    assert!(
        problems.iter().any(|p| p.contains("nowhere")),
        "got: {problems:?}"
    );
}

/// set_material reports unknown nodes as a tool error; known nodes land and show in the
/// print.
#[test]
fn set_material_errors_on_unknown_nodes_and_names_known_ones() {
    let mut c = Client::spawn();
    c.initialize();
    c.tool_ok(60, "open", json!({"doc": BRACKET}));

    c.send(&json!({"jsonrpc": "2.0", "id": 61, "method": "tools/call",
                   "params": {"name": "set_material", "arguments": {"node": "nope", "material": "pla"}} }));
    let reply = c.next_reply();
    assert_eq!(reply["result"]["isError"], true);

    let _ = c.tool_ok(
        62,
        "set_material",
        json!({"node": "base", "material": "pla"}),
    );
    let printed = c.tool_ok(63, "doc_text", json!({}));
    let text = printed["text"].as_str().unwrap();
    assert!(text.contains("material pla"), "got: {text}");
}

/// CAD primitive authoring (`list_shapes`, `upsert_shape`, `delete_entity`) and coupled
/// multi-physics synthesis (`list_coupled_systems`, `solve_coupled_system`,
/// `optimise_coupled_system`) round-trip through the MCP server.
#[test]
fn cad_authoring_and_coupled_synthesis_round_trip() {
    let mut c = Client::spawn();
    c.initialize();
    c.tool_ok(70, "open", json!({"doc": BRACKET}));

    let shapes = c.tool_ok(71, "list_shapes", json!({}));
    assert_eq!(shapes["shapes"].as_array().unwrap().len(), 5);

    let upserted = c.tool_ok(
        72,
        "upsert_shape",
        json!({
            "id": "rib_gusset",
            "kind": "box",
            "op": "add",
            "blend": 1.5,
            "size": [12.0, 4.0, 10.0],
            "at": [10.0, 0.0, 5.0],
            "color": "#38BDF8"
        }),
    );
    assert_eq!(upserted["action"], "created");
    assert_eq!(upserted["shapes"], 6);
    assert_eq!(upserted["problems"], json!([]));

    let deleted = c.tool_ok(73, "delete_entity", json!({"id": "rib_gusset"}));
    assert_eq!(deleted["kind"], "shape");

    let catalog = c.tool_ok(74, "list_coupled_systems", json!({}));
    let systems = catalog["systems"].as_array().unwrap();
    assert_eq!(systems.len(), 6);
    assert_eq!(
        systems[0]["system_id"],
        "pilkington_float_bath_cvd_coater_v1"
    );
    assert_eq!(systems[1]["system_id"], "regen_nozzle_h2_v1");
    assert_eq!(systems[2]["system_id"], "solar_candle_ignition_v1");
    assert_eq!(systems[3]["system_id"], "jwst_fastener_fixing_envelope_v1");
    assert_eq!(systems[4]["system_id"], "deadcat_4in_gemini_antenna_v1");
    assert_eq!(systems[5]["system_id"], "annular_swirl_spray_combustor_v1");

    // Optimise the Regenerative Cooled Rocket Nozzle system via Sparse Adjoint steps
    // and verify that its 3D `.fsm` twin is automatically synced into the open CAD document.
    let opt = c.tool_ok(
        75,
        "optimise_coupled_system",
        json!({
            "system_id": "regen_nozzle_h2_v1",
            "steps": 2,
            "sync_cad": true
        }),
    );
    assert_eq!(opt["synced_to_cad_doc"], true);
    assert!(opt["fsm_3d"]
        .as_str()
        .unwrap()
        .contains("Supercritical-H2 Rocket Nozzle"));

    let shapes_after = c.tool_ok(76, "list_shapes", json!({}));
    assert!(shapes_after["name"]
        .as_str()
        .unwrap()
        .contains("Supercritical-H2 Rocket Nozzle"));
    assert_eq!(shapes_after["shapes"].as_array().unwrap().len(), 8);

    // Solve the 1D->3D projected rocket nozzle `.fsm` twin in 3D thermo-mechanical FEA
    let solved_nozzle = c.tool_ok(
        77,
        "solve",
        json!({
            "kind": "solve",
            "dofs": 8000
        }),
    );
    assert_eq!(solved_nozzle["status"], "ok");
    let cases = solved_nozzle["single"]["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 2);
    assert!(cases[0]["max_vm_elem"].as_f64().unwrap() > 1.0);
    let graded = &solved_nozzle["single"]["graded"];
    assert!(graded["mass_g"].as_f64().unwrap() < graded["solid_mass_g"].as_f64().unwrap() * 0.70);
    assert!(
        graded["max_layer_peel"].as_array().unwrap()[1]
            .as_f64()
            .unwrap()
            < 0.60
    );
}

#[test]
fn spatial_boundary_conditions_round_trip_and_solve_over_mcp() {
    let mut c = Client::spawn();
    let _ = c.ask(
        1,
        "initialize",
        json!({"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}),
    );
    c.tool_ok(
        2,
        "new_document",
        json!({"name": "MCP Spatial BC Wall", "material": "ss316l"}),
    );
    c.tool_ok(
        3,
        "upsert_shape",
        json!({"id": "wall", "kind": "box", "size": [4.0, 10.0, 20.0], "at": [2.0, 5.0, 10.0]}),
    );
    c.tool_ok(
        4,
        "add_region",
        json!({"id": "base", "selectors": [{"shape": "wall", "face": "nz"}]}),
    );
    c.tool_ok(
        5,
        "add_region",
        json!({"id": "wet", "selectors": [{"shape": "wall", "face": "nx"}]}),
    );
    c.tool_ok(
        6,
        "add_region",
        json!({"id": "dry", "selectors": [{"shape": "wall", "face": "px"}]}),
    );
    c.tool_ok(
        7,
        "add_support",
        json!({"id": "fix_base", "region": "base", "fixed": [true, true, true]}),
    );
    let r_load = c.tool_ok(
        8,
        "add_load",
        json!({"id": "hydro", "region": "wet", "pressure": 5.0, "pressure_fn": "0.5 * (20 - z)", "case": "Hydro"}),
    );
    assert!(
        r_load["problems"].as_array().unwrap().is_empty(),
        "{r_load}"
    );
    let r_temp = c.tool_ok(
        9,
        "add_temperature",
        json!({"id": "t_grad", "region": "wet", "temp_fn": "20 + 3 * z", "case": "Thermal"}),
    );
    assert!(
        r_temp["problems"].as_array().unwrap().is_empty(),
        "{r_temp}"
    );
    let r_conv = c.tool_ok(
        10,
        "add_convection",
        json!({"id": "c_grad", "region": "dry", "h_fn": "0.02 + 0.002 * z", "tinf_fn": "20 + 0.5 * z", "case": "Thermal"}),
    );
    assert!(
        r_conv["problems"].as_array().unwrap().is_empty(),
        "{r_conv}"
    );
    let r_hf = c.tool_ok(
        11,
        "add_heatflux",
        json!({"id": "hf_grad", "region": "dry", "q_fn": "0.1 * sin(pi * z / 20)", "case": "Thermal"}),
    );
    assert!(r_hf["problems"].as_array().unwrap().is_empty(), "{r_hf}");

    let txt = c.tool_ok(12, "doc_text", json!({}));
    let fsm_str = txt["text"].as_str().expect("doc_text.text");
    assert!(fsm_str.contains("pressure_fn=\"0.5 * (20 - z)\""));
    assert!(fsm_str.contains("temp_fn=\"20 + 3 * z\""));
    assert!(fsm_str.contains("h_fn=\"0.02 + 0.002 * z\""));
    assert!(fsm_str.contains("tinf_fn=\"20 + 0.5 * z\""));
    assert!(fsm_str.contains("q_fn=\"0.1 * sin(pi * z / 20)\""));

    let solved = c.tool_ok(13, "solve", json!({"kind": "solve", "h": 3.0}));
    assert_eq!(solved["status"], "ok");
    assert_eq!(solved["single"]["cases"].as_array().unwrap().len(), 2);

    let del = c.tool_ok(14, "delete_entity", json!({"id": "hf_grad"}));
    assert_eq!(del["kind"], "heatflux");
}

#[test]
fn parametric_sketch_persists_in_fsm_and_reacts_to_set_let_over_mcp() {
    let mut c = Client::spawn();
    c.initialize();
    c.tool_ok(
        2,
        "new_document",
        json!({"name": "MCP Persistent Sketch", "material": "ss316l"}),
    );
    c.tool_ok(3, "set_let", json!({"name": "boss_w", "value": 20.0}));
    c.tool_ok(4, "set_let", json!({"name": "boss_d", "value": 16.0}));

    let feat = c.tool_ok(
        5,
        "apply_sketch_feature",
        json!({
            "feature_id": "boss1",
            "sketch_id": "sk_boss",
            "operation": {"kind": "boss_extrude", "height": 12.0},
            "sketch": {
                "id": "sk_boss",
                "plane": {"kind": "xy"},
                "points": [
                    {"id": "p0", "x": -10.0, "y": -8.0},
                    {"id": "p1", "x": 10.0, "y": -8.0},
                    {"id": "p2", "x": 10.0, "y": 8.0},
                    {"id": "p3", "x": -10.0, "y": 8.0}
                ],
                "segments": [
                    {"id": "s0", "p1": "p0", "p2": "p1"},
                    {"id": "s1", "p1": "p1", "p2": "p2"},
                    {"id": "s2", "p1": "p2", "p2": "p3"},
                    {"id": "s3", "p1": "p3", "p2": "p0"}
                ],
                "constraints": [
                    {"id": "c_fix", "kind": "fixed", "point": "p0", "x": -10.0, "y": -8.0},
                    {"id": "c_h0", "kind": "horizontal", "segment": "s0"},
                    {"id": "c_h2", "kind": "horizontal", "segment": "s2"},
                    {"id": "c_v1", "kind": "vertical", "segment": "s1"},
                    {"id": "c_v3", "kind": "vertical", "segment": "s3"},
                    {"id": "c_w", "kind": "distance", "segment": "s0", "value": 20.0, "expr": "boss_w"},
                    {"id": "c_d", "kind": "distance", "segment": "s1", "value": 16.0, "expr": "boss_d"}
                ]
            }
        }),
    );
    assert!(feat["problems"].as_array().unwrap().is_empty(), "{feat}");
    assert_eq!(feat["sketches"], 1);
    assert_eq!(feat["sketch_features"], 1);

    let insp = c.tool_ok(6, "inspect", json!({}));
    assert_eq!(insp["sketches"].as_array().unwrap().len(), 1);
    assert_eq!(insp["sketch_features"].as_array().unwrap().len(), 1);

    let txt = c.tool_ok(7, "doc_text", json!({}));
    let fsm_str = txt["text"].as_str().expect("doc_text.text");
    assert!(fsm_str.contains("sketch sk_boss"), "{fsm_str}");
    assert!(
        fsm_str.contains("sketchfeature boss1 sketch=sk_boss"),
        "{fsm_str}"
    );

    // Re-open the printed `.fsm` text and verify the sketch binding survives round-trip.
    c.tool_ok(8, "open", json!({"doc": fsm_str}));
    c.tool_ok(9, "set_let", json!({"name": "boss_w", "value": 34.0}));

    let shapes = c.tool_ok(10, "list_shapes", json!({}));
    let profile = shapes["shapes"][0]["kind"]["profile"]
        .as_array()
        .expect("extrude profile");
    let xs: Vec<f64> = profile.iter().map(|v| v["x"].as_f64().unwrap()).collect();
    let span_x = xs.iter().cloned().fold(f64::NEG_INFINITY, f64::max)
        - xs.iter().cloned().fold(f64::INFINITY, f64::min);
    assert!(
        (span_x - 34.0).abs() < 1e-4,
        "expected boss_w=34 to update 3D extrude profile span to 34 mm, got {span_x} ({profile:?})"
    );
}

#[test]
fn declarative_fsm_system_block_solves_optimises_and_projects_1d_bcs_onto_3d_fea_over_mcp() {
    let fsm_doc = "\
fieldsmith 1
name \"User-Authored 1D Cooled Duct\"
material ss316l
let wall_t = 2.5
cylinder outer_wall r=8 + wall_t h=80 at=(0, 0, 40)
cylinder inner_bore r=8 h=84 at=(0, 0, 40) subtract
region bore_surf = inner_bore.side
region outer_surf = outer_wall.side
region base_cap = outer_wall.bottom
support fix_base base_cap fixed=xyz
convection bore_cool bore_surf h=0.01 tinf=25 case=\"Thermal\"
heatflux outer_heat outer_surf q=0.25 case=\"Thermal\"

system user_duct_cooler title=\"1D Convective Duct Cooler\" sector=\"Thermal-Fluids\" nodes=17 span=(0, 80) axis=z {
  design mdot nominal=0.03 min=0.015 max=0.20 unit=\"kg/s\" symbol=\"m_dot\"
  design wall_t nominal=2.5 min=1.5 max=5.0 unit=\"mm\" symbol=\"t_w\" category=geometry
  epistemic h_mult nominal=1.0 sigma=0.1 min=0.7 max=1.3 unit=\"-\" symbol=\"c_h\"
  state T_f init=\"25\" scale=100 unit=\"C\" symbol=\"T_f\"
  state T_w init=\"95\" scale=100 unit=\"C\" symbol=\"T_w\"
  aux h_eff expr=\"0.022 * h_mult * (mdot / 0.05)^0.8\"
  aux q_in expr=\"1.25 * (1 + 0.25 * sin(pi * s / L))\"
  residual T_f eq=\"4180 * mdot * d_ds(T_f) - 2 * pi * 8 * h_eff * (T_w - T_f)\" bc_left=\"T_f - 25\"
  residual T_w eq=\"-16 * wall_t * d2_ds2(T_w) + h_eff * (T_w - T_f) - q_in\" bc_left=\"d_ds(T_w)\" bc_right=\"d_ds(T_w)\"
  objective peak_wall expr=\"T_w\" reduce=max kind=upper limit=95 unit=\"C\" symbol=\"T_max\"
  objective flow_cost expr=\"mdot\" reduce=value kind=minimize unit=\"kg/s\" symbol=\"m_dot\"
  bind bore_cool attr=h expr=\"h_eff\"
  bind bore_cool attr=tinf expr=\"T_f\"
  bind outer_heat attr=q expr=\"q_in\"
}
solve size=6 tref=20 build=(0, 0)
";

    let mut c = Client::spawn();
    c.initialize();
    c.tool_ok(70, "open", json!({"doc": fsm_doc}));

    let cat = c.tool_ok(71, "list_coupled_systems", json!({}));
    let first = &cat["systems"][0];
    assert_eq!(first["system_id"], "user_duct_cooler");
    assert_eq!(first["is_declarative_doc_system"], true);
    assert_eq!(first["num_dofs"], 34);

    // Solve without even passing system_id — defaults to open document's declarative `system`!
    let solved = c.tool_ok(72, "solve_coupled_system", json!({}));
    assert_eq!(solved["analysis"]["system_id"], "user_duct_cooler");
    assert!(solved["analysis"]["final_residual_l2"].as_f64().unwrap() < 1e-9);
    assert!(
        solved["analysis"]["adjoint_vs_tangent_max_rel_err"]
            .as_f64()
            .unwrap()
            < 1e-5
    );
    let t_peak_0 = solved["analysis"]["objectives"][0].as_f64().unwrap();
    assert!(
        t_peak_0 > 95.0,
        "low-flow nominal should exceed 95 C limit, got {t_peak_0}"
    );

    // Take 3 Sparse Adjoint optimisation steps — increases `mdot` to reduce `peak_wall`!
    let opt = c.tool_ok(73, "optimise_coupled_system", json!({"steps": 3}));
    let t_peak_opt = opt["final_objectives"][0].as_f64().unwrap();
    assert!(
        t_peak_opt < t_peak_0,
        "Adjoint optimisation must reduce peak wall temp: {t_peak_opt} >= {t_peak_0}"
    );

    // Verify 1D `lerp(z, ...)` profiles landed on the session `.fsm` document AND 3D FEA solves cleanly!
    let insp = c.tool_ok(74, "inspect", json!({}));
    let tinf_fn = insp["convections"][0]["t_inf_expr"]
        .as_str()
        .expect("projected t_inf_expr");
    assert!(tinf_fn.starts_with("lerp(z, 0, 25"), "got {tinf_fn}");

    let fea = c.tool_ok(75, "solve", json!({"kind": "solve", "h": 6.0}));
    assert_eq!(fea["status"], "ok", "{fea}");
    assert!(
        fea["single"]["cases"][0]["max_von_mises"].as_f64().unwrap() > 0.0,
        "{fea}"
    );
}

#[test]
fn epistemic_uq_and_robust_p90_contract_optimisation_over_mcp() {
    let mut c = Client::spawn();
    c.initialize();
    let fsm_src = "\
fieldsmith 1
name \"MCP Epistemic Cantilever\"
material ss316l
let d = 9.0
box beam size=(80, d, 12) at=(40, 0, 0)
region root = beam.nx
region tip = beam.px
support clamp root fixed=xyz
load pull tip force=(0, -600, 0)
";
    c.tool_ok(2, "open", json!({"doc": fsm_src}));
    c.tool_ok(
        3,
        "upsert_uncertainty",
        json!({"label": "Depth tolerance", "param": "d", "std": 0.30, "unit": "mm"}),
    );
    c.tool_ok(
        4,
        "upsert_uncertainty",
        json!({"label": "Load jitter", "param": "pull.force.1", "cv": 0.12, "unit": "N"}),
    );
    let uq_env = c.tool_ok(5, "uq", json!({"dofs": 6000}));
    assert_eq!(uq_env["status"], "ok");
    assert!(uq_env["uq"]["solves_run"].as_u64().unwrap() <= 3);
    let vm_row = uq_env["uq"]["metrics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["metric"] == "max_vm_elem")
        .expect("max_vm_elem row");
    assert!(vm_row["p90"].as_f64().unwrap() > vm_row["p50"].as_f64().unwrap() + 15.0);

    c.tool_ok(
        6,
        "upsert_assert",
        json!({"label": "Robust p90 stress", "metric": "p90.max_vm_elem", "target": "<= 190", "unit": "MPa"}),
    );
    let ver_before = c.tool_ok(7, "verify", json!({"dofs": 6000}));
    assert_eq!(ver_before["status"], "refusal");

    let opt = c.tool_ok(
        8,
        "optimise",
        json!({"objective": "mass_g", "params": ["d"], "bounds": {"d": [8.5, 16.0]}, "dofs": 6000}),
    );
    assert_eq!(opt["status"], "ok", "{opt}");
    let ver_after = c.tool_ok(9, "verify", json!({"dofs": 6000}));
    assert_eq!(ver_after["status"], "ok", "{ver_after}");
}

#[test]
fn bolted_flange_insert_reconfigure_evaluate_and_preload_uq_over_mcp() {
    let mut c = Client::spawn();
    c.initialize();
    let fsm_src = "\
fieldsmith 1
name \"MCP Bolted Flange\"
material al7075
box flange size=(70, 50, 12) at=(0, 0, 6)
region base_root = flange.nx
support base_fix base_root fixed=xyz
";
    c.tool_ok(10, "open", json!({"doc": fsm_src}));
    let ins = c.tool_ok(
        11,
        "insert_fixing",
        json!({
            "kind": "hex_cap_bolt",
            "size": "M5",
            "engagement_mm": 10.0,
            "host_id": "flange",
            "host_face": "top",
            "placement_mode": "flange_4_corners",
            "flange_inset_x_mm": 12.0,
            "flange_inset_y_mm": 10.0,
            "include_washer": true,
            "associated_nut": "nyloc_nut",
            "preload_cv": 0.15,
            "fastener_material": "steel_10_9"
        }),
    );
    assert_eq!(ins["problems"].as_array().unwrap().len(), 0, "{ins}");
    assert_eq!(ins["loads"].as_u64(), Some(4));
    assert_eq!(ins["uncertainties"].as_u64(), Some(1));
    let first_id = ins["fixing"]["first_new_id"]
        .as_str()
        .expect("first_new_id")
        .to_string();

    let reconf = c.tool_ok(
        12,
        "reconfigure_fixing",
        json!({
            "selected_node_id": first_id,
            "include_washer": true,
            "associated_nut": "hex_nut",
            "fastener_material": "ti64"
        }),
    );
    assert_eq!(reconf["problems"].as_array().unwrap().len(), 0, "{reconf}");
    assert_eq!(reconf["fixing_stack"]["associated_nut"], "hex_nut");
    assert_eq!(reconf["fixing_stack"]["fastener_material"], "ti64");

    let eval = c.tool_ok(
        13,
        "evaluate_fixing",
        json!({
            "fixing_kind": "hex_cap_bolt",
            "nominal_d_mm": 5.0,
            "pitch_mm": 0.8,
            "engagement_length_mm": 10.0,
            "substrate_material": "al7075",
            "fastener_material": "ti64",
            "include_washer": true,
            "associated_nut": "hex_nut"
        }),
    );
    assert_eq!(eval["status"], "ok", "{eval}");
    assert!(
        eval["fixing"]["envelope"]["holdable_forces"]["safe_working_axial_load_n"]
            .as_f64()
            .unwrap()
            > 100.0
    );
    assert_eq!(eval["fixing"]["benchmarks"].as_array().unwrap().len(), 4);

    let uq_env = c.tool_ok(14, "uq", json!({"dofs": 14000}));
    assert_eq!(uq_env["status"], "ok", "{uq_env}");
    assert!(uq_env["uq"]["solves_run"].as_u64().unwrap() <= 3);
}

#[test]
fn clinching_stamp_dial_optimal_x_evaluate_and_3d_j2_solve_over_mcp() {
    let mut c = Client::spawn();
    c.initialize();
    let fsm_src = "\
fieldsmith 1
name \"MCP DC04 Clinch Sheet\"
material mat_dc04
box sheet size=(40, 26, 3.0) at=(0, 0, 1.5)
region clamp_end = sheet.nx
support fix clamp_end fixed=xyz
";
    c.tool_ok(20, "open", json!({"doc": fsm_src}));
    let stamped = c.tool_ok(
        21,
        "apply_clinching",
        json!({
            "insert_joint": true,
            "host_id": "sheet",
            "bottom_thickness_x_mm": 1.25,
            "j2_plasticity": true,
            "bottom_x_std_mm": 0.05
        }),
    );
    assert_eq!(
        stamped["problems"].as_array().unwrap().len(),
        0,
        "{stamped}"
    );
    assert_eq!(stamped["uncertainties"].as_u64(), Some(1));
    assert_eq!(stamped["clinching"]["j2_active"], true);

    let dialed = c.tool_ok(
        22,
        "apply_clinching",
        json!({
            "dial_optimal_x": true,
            "load_angle_deg": 45.0
        }),
    );
    let x_opt = dialed["clinching"]["optimal_x_mm"].as_f64().unwrap();
    let x_app = dialed["clinching"]["applied_x_mm"].as_f64().unwrap();
    assert!((x_opt - x_app).abs() < 1e-9);

    let eval = c.tool_ok(23, "evaluate_clinching", json!({}));
    assert_eq!(eval["status"], "ok", "{eval}");
    assert_eq!(eval["clinching"]["curve"].as_array().unwrap().len(), 51);
    assert!(
        eval["clinching"]["peak_strength_3d_nonlinear_n"]
            .as_f64()
            .unwrap()
            > 500.0
    );

    let solved = c.tool_ok(24, "solve", json!({"kind": "solve", "dofs": 8000}));
    assert_eq!(solved["status"], "ok", "{solved}");
}

#[test]
fn transient_solve_tracks_thermal_shock_peak_above_steady_state() {
    let mut c = Client::spawn();
    c.initialize();
    let doc = "\
fieldsmith 1
name \"Quenched SS316L Slab\"
material ss316l
solve tref=320 t_end=2.0 steps=10 t_init=320
box slab size=(6, 6, 10) at=(3, 3, 5)
region sx = slab.nx
region sy = slab.ny
region sz = slab.nz
region quench = slab.pz
support fx sx fixed=x
support fy sy fixed=y
support fz sz fixed=z
convection q quench h=0.015 tinf=20
assert \"Peak shock stress exceeds 150 MPa\" metric=\"peak_transient_vm\" target=\">= 150\" unit=\"MPa\"
assert \"Steady-state limit is stress-free\" metric=\"steady_limit_vm_elem\" target=\"<= 0.1\" unit=\"MPa\"
";
    c.tool_ok(30, "open", json!({ "doc": doc }));
    let tr = c.tool_ok(31, "transient_solve", json!({ "dofs": 8000 }));
    assert_eq!(tr["status"], "ok", "{tr}");
    let case0 = &tr["transient"]["cases"][0];
    assert_eq!(case0["scheme"], "bdf2");
    assert_eq!(case0["timeline"].as_array().unwrap().len(), 11);
    let peak_vm = case0["peak_vm_elem"].as_f64().unwrap();
    let steady_vm = case0["steady_limit_vm_elem"].as_f64().unwrap();
    assert!(
        peak_vm > 150.0,
        "expected peak shock > 150 MPa, got {peak_vm}"
    );
    assert!(
        steady_vm < 0.05,
        "expected steady limit ~ 0 MPa, got {steady_vm}"
    );

    let ver = c.tool_ok(32, "verify", json!({ "dofs": 8000 }));
    assert_eq!(ver["status"], "ok", "{ver}");
    assert_eq!(ver["verification"]["all_passed"], true);
}

#[test]
fn unilateral_contact_add_solve_and_verify_over_mcp() {
    let mut c = Client::spawn();
    c.initialize();
    let doc = "\
fieldsmith 1
name \"MCP Unilateral Prying Flange\"
material ti64
box flange size=(40, 10, 6) at=(20, 5, 3)
box bolt_pad size=(6, 10, 2) at=(10, 5, 7)
box tip_pad size=(6, 10, 2) at=(37, 5, 7)
region bolt_head = bolt_pad.pz
region bed = flange.nz
region tip = tip_pad.pz
support clamp bolt_head fixed=xyz
load pry tip force=(0, 0, 300) case=\"Prying\"
assert \"Partial contact ratio\" metric=\"contact_area_ratio:Prying\" target=\"<= 0.55\"
assert \"Prying amplification\" metric=\"contact_force_n:Prying\" target=\">= 800\" unit=\"N\"
assert \"Heel liftoff\" metric=\"max_liftoff_mm:Prying\" target=\">= 0.05\" unit=\"mm\"
";
    c.tool_ok(40, "open", json!({ "doc": doc }));
    let added = c.tool_ok(
        41,
        "add_contact",
        json!({
            "id": "seat",
            "region": "bed",
            "k": 50000.0,
            "gap": 0.0
        }),
    );
    assert_eq!(added["added"], "seat", "{added}");
    assert_eq!(added["problems"].as_array().unwrap().len(), 0);

    let insp = c.tool_ok(42, "inspect", json!({}));
    assert_eq!(insp["contacts"].as_array().unwrap().len(), 1);

    let solved = c.tool_ok(43, "solve", json!({ "kind": "solve", "dofs": 10000 }));
    assert_eq!(solved["status"], "ok", "{solved}");
    let rep = &solved["single"]["cases"][0]["contact_reports"][0];
    assert_eq!(rep["id"], "seat");
    assert!(rep["contact_area_ratio"].as_f64().unwrap() < 0.55);
    assert!(rep["contact_force_n"].as_f64().unwrap() > 800.0);
    assert!(rep["max_liftoff_mm"].as_f64().unwrap() > 0.05);

    let ver = c.tool_ok(44, "verify", json!({ "dofs": 10000 }));
    assert_eq!(ver["status"], "ok", "{ver}");
    assert_eq!(ver["verification"]["all_passed"], true);
}

#[test]
fn tpms_porous_hx_set_solve_and_verify_over_mcp() {
    let mut c = Client::spawn();
    c.initialize();
    let doc = "\
fieldsmith 1
name \"MCP Graded Gyroid Counterflow Recuperator\"
material alsi10mg
box core size=(50, 20, 20)
region hot_in = core.nx
region hot_out = core.px
support mount hot_in fixed=xyz
load internal_p hot_out pressure=0.5
fill gyroid sheet cell=5 skin=0 rho=(0.25, 0.25) wall=0.2
assert \"Recuperator duty\" metric=\"hx_heat_duty_w\" target=\">= 1500\" unit=\"W\"
assert \"Effectiveness\" metric=\"hx_effectiveness\" target=\">= 0.15\"
assert \"Pressure drop bound\" metric=\"hx_pressure_drop_kpa\" target=\"<= 5.0\" unit=\"kPa\"
";
    c.tool_ok(50, "open", json!({ "doc": doc }));
    let configured = c.tool_ok(
        51,
        "set_hx",
        json!({
            "inlet": "hot_in",
            "outlet": "hot_out",
            "mdot": 0.06,
            "tin": 85.0,
            "fluid": "water",
            "arrangement": "counterflow",
            "cold_mdot": 0.06,
            "cold_tin": 20.0,
            "pout_kpa": 100.0
        }),
    );
    assert_eq!(configured["hx"]["inlet"], "hot_in", "{configured}");
    assert_eq!(configured["problems"].as_array().unwrap().len(), 0);

    let insp = c.tool_ok(52, "inspect", json!({}));
    assert_eq!(insp["hx"]["arrangement"], "counterflow");

    let solved = c.tool_ok(53, "solve", json!({ "kind": "solve", "dofs": 6000 }));
    assert_eq!(solved["status"], "ok", "{solved}");
    let hx = &solved["single"]["graded"]["hx"];
    assert!(hx["heat_duty_w"].as_f64().unwrap() > 1500.0, "{hx}");
    assert!(hx["effectiveness"].as_f64().unwrap() > 0.15, "{hx}");
    assert!(hx["pressure_drop_kpa"].as_f64().unwrap() < 5.0, "{hx}");

    let ver = c.tool_ok(54, "verify", json!({ "dofs": 6000 }));
    assert_eq!(ver["status"], "ok", "{ver}");
    assert_eq!(ver["verification"]["all_passed"], true);
}

#[test]
fn sdf_section_coupled_system_reacts_to_3d_shape_and_fill_edits_over_mcp() {
    let mut c = Client::spawn();
    c.initialize();
    let doc = "\
fieldsmith 1
name \"MCP SDF Section-Coupled Coolant Duct\"
material alsi10mg
let r_bore = 5.0
cylinder jacket r=10 h=60 at=(0, 0, 30)
cylinder bore r=r_bore h=64 at=(0, 0, 30) subtract
region mount_end = jacket.bottom
region wet_bore = bore.side
region hot_od = jacket.side
support clamp mount_end fixed=xyz
convection cool wet_bore h=0.012 tinf=25 case=\"Thermal\"
heatflux heat hot_od q=0.25 case=\"Thermal\"
system sdf_duct title=\"3D SDF Section-Coupled Duct\" sector=\"Thermal-Fluids\" nodes=13 span=(0, 60) axis=z {
  section A_flow prop=area mode=void h=0.20
  section P_wet prop=perimeter mode=void h=0.20
  section D_h prop=dh mode=void h=0.20
  design r_bore nominal=5.0 min=3.0 max=7.5 unit=\"mm\" symbol=\"r_b\" category=geometry
  design mdot nominal=0.015 min=0.005 max=0.08 unit=\"kg/s\" symbol=\"m_dot\"
  state p_f init=\"100\" scale=100 unit=\"kPa\" symbol=\"p_f\"
  state T_f init=\"25\" scale=100 unit=\"C\" symbol=\"T_f\"
  aux u_f expr=\"(mdot / 0.998) / (A_flow * 1e-6)\"
  aux dp_ds expr=\"-32 * 0.001 * u_f / (D_h * D_h)\"
  aux h_conv expr=\"3.66 * 0.0006 / D_h\"
  aux q_lin expr=\"0.25 * 2 * pi * 10\"
  residual p_f eq=\"d_ds(p_f) - dp_ds\" bc_left=\"p_f - 100\"
  residual T_f eq=\"4180 * mdot * d_ds(T_f) - q_lin\" bc_left=\"T_f - 25\"
  objective dp_total expr=\"100 - p_f\" reduce=exit kind=upper limit=5.0 unit=\"kPa\" symbol=\"dp\"
  objective t_out expr=\"T_f\" reduce=exit kind=upper limit=60.0 unit=\"C\" symbol=\"T_out\"
  bind cool attr=h expr=\"h_conv\"
  bind cool attr=tinf expr=\"T_f\"
}
assert \"Flow area matches bore\" metric=\"section.A_flow.mean\" target=113.097 tol=\"3%\" unit=\"mm^2\"
assert \"Pressure drop positive\" metric=\"sys.dp_total\" target=\">= 0.001\" unit=\"kPa\"
solve size=6 tref=20
";
    c.tool_ok(60, "open", json!({ "doc": doc }));

    // 1. Solve at r_bore = 5.0 mm: A_flow ≈ pi * 25 = 78.54 mm^2
    let s1 = c.tool_ok(61, "solve_coupled_system", json!({}));
    let a1 = s1["declarative_visual"]["sections"][0]["mean"]
        .as_f64()
        .unwrap();
    let dp1 = s1["analysis"]["objectives"][0].as_f64().unwrap();
    assert!(
        (a1 - std::f64::consts::PI * 25.0).abs() / (std::f64::consts::PI * 25.0) < 0.02,
        "expected A_flow ~ 78.54 mm^2, got {a1}"
    );
    // Two-way geometric adjoint sensitivity d(dp_total)/d(r_bore) must be negative
    let d_dp_dr = s1["analysis"]["design_sensitivities"][0][0]
        .as_f64()
        .unwrap();
    assert!(
        d_dp_dr < 0.0,
        "widening bore must reduce pressure drop: d(dp)/dr_bore = {d_dp_dr}"
    );

    // 2. Mutate 3D CAD geometry `let r_bore = 6.0` over MCP and re-solve coupled system
    c.tool_ok(62, "set_let", json!({ "name": "r_bore", "value": 6.0 }));
    let s2 = c.tool_ok(63, "solve_coupled_system", json!({}));
    let a2 = s2["declarative_visual"]["sections"][0]["mean"]
        .as_f64()
        .unwrap();
    let dp2 = s2["analysis"]["objectives"][0].as_f64().unwrap();
    assert!(
        (a2 - std::f64::consts::PI * 36.0).abs() / (std::f64::consts::PI * 36.0) < 0.02,
        "expected A_flow ~ 113.10 mm^2 after set_let r_bore=6, got {a2}"
    );
    assert!(
        dp2 < 0.55 * dp1,
        "expected Hagen-Poiseuille dp ~(5/6)^4 = 0.482x drop: dp1={dp1}, dp2={dp2}"
    );

    // 3. Full 3D P2 FEA `solve` includes `single.system.sections` & `verify` passes both `section.*` and `sys.*`
    let fea = c.tool_ok(64, "solve", json!({ "kind": "solve", "dofs": 6000 }));
    assert_eq!(fea["status"], "ok", "{fea}");
    let fea_sec = &fea["single"]["system"]["sections"][0];
    assert_eq!(fea_sec["name"], "A_flow");
    assert!((fea_sec["mean"].as_f64().unwrap() - a2).abs() < 1e-6);

    let ver = c.tool_ok(65, "verify", json!({ "dofs": 6000 }));
    assert_eq!(ver["status"], "ok", "{ver}");
    assert_eq!(ver["verification"]["all_passed"], true, "{ver}");
}

#[test]
fn upsert_observe_and_calibrate_updates_posterior_fsm_and_passes_p90() {
    let mut c = Client::spawn();
    c.initialize();

    let raw = "\
fieldsmith 1
name \"MCP Bench Calibration\"
material alsi10mg
let f_tip = 100.0
box beam size=(60, 12, 6) at=(30, 6, 3)
region root = beam.nx
region tip = beam.px
support fix root fixed=xyz
load push tip force=(0, 0, -f_tip)
uncertainty \"Load cell prior\" param=\"f_tip\" std=35.0 unit=\"N\"
assert \"Posterior p90 deflection\" metric=\"p90.max_displacement\" target=\"<= 0.145\" unit=\"mm\"
solve size=4.0
";
    c.tool_ok(70, "open", json!({ "doc": raw }));

    // Before calibration, wide prior σ = 35 N violates p90.max_displacement <= 0.145 mm
    let ver0 = c.tool_ok(71, "verify", json!({}));
    assert_eq!(ver0["status"], "refusal", "{ver0}");

    // Record empirical laser vibrometer bench observation via `upsert_observe`
    let obs = c.tool_ok(
        72,
        "upsert_observe",
        json!({
            "label": "Laser vibrometer w_tip",
            "metric": "max_displacement",
            "measured": 0.125,
            "std": 0.005,
            "unit": "mm",
        }),
    );
    assert_eq!(obs["observations"].as_array().unwrap().len(), 1);

    // Run Bayesian MAP calibration (`apply: true` updates session document to posterior)
    let cal = c.tool_ok(73, "calibrate", json!({ "apply": true }));
    assert_eq!(cal["status"], "ok", "{cal}");
    assert_eq!(cal["calibration"]["converged"], true, "{cal}");
    let red_pct = cal["calibration"]["parameters"][0]["sigma_reduction_pct"]
        .as_f64()
        .unwrap();
    assert!(
        red_pct > 75.0,
        "expected >75% sigma reduction, got {red_pct}"
    );

    // Subsequent `verify` on the updated session document passes `p90.max_displacement`
    let ver1 = c.tool_ok(74, "verify", json!({}));
    assert_eq!(ver1["status"], "ok", "{ver1}");
    assert_eq!(ver1["verification"]["all_passed"], true, "{ver1}");

    // `delete_observe` removes the bench reading cleanly
    let del = c.tool_ok(
        75,
        "delete_observe",
        json!({ "label": "Laser vibrometer w_tip" }),
    );
    assert_eq!(del["observations"].as_array().unwrap().len(), 0);
}

/// V81 feature reachability over MCP: the document-free `solve_machine_twin` analytical tool
/// (mirrors `solve_drone_antenna`) drives the same `fieldsmith_solve::machine` engine as the
/// browser workbench / CLI `machine` verb / `.fsm machine` core dispatch. Asserts the bundled
/// exokey-clamp preset toolpath on Ian's duet_home_made plant compensates (>50% error reduction),
/// the X/Y/Z compliance maps + modes populate, the thermal loop activates and a perfect model
/// fully compensates the drift, an inline toolpath re-solves, and an unknown preset errors.
#[test]
fn machine_twin_compensation_over_mcp() {
    let mut c = Client::spawn();
    c.initialize();

    // Cold solve: bundled preset plant + preset toolpath, 15% model error, 11×11 maps.
    let cold = c.tool_ok(
        80,
        "solve_machine_twin",
        json!({ "preset": "duet_home_made", "preset_toolpath": "exokey-clamp", "model_error_frac": 0.15, "map_n": 11 }),
    );
    let stats = &cold["stats"];
    let uncomp = stats["uncomp_rms_um"].as_f64().unwrap();
    let comp = stats["comp_rms_um"].as_f64().unwrap();
    assert!(stats["n_cutting"].as_u64().unwrap() > 0, "{stats}");
    assert!(
        uncomp > 5.0,
        "expected tens-of-µm uncompensated error, got {uncomp}"
    );
    assert!(
        comp < uncomp * 0.5,
        "expected >50% reduction: {uncomp} -> {comp}"
    );
    assert!(stats["improvement_pct"].as_f64().unwrap() > 50.0, "{stats}");
    assert_eq!(
        cold["modes"].as_array().unwrap().len(),
        3,
        "{}",
        cold["modes"]
    );
    assert_eq!(
        cold["compliance_map"]["values"].as_array().unwrap().len(),
        121
    );
    assert_eq!(
        cold["compliance_map_x"]["values"].as_array().unwrap().len(),
        121
    );
    assert_eq!(
        cold["compliance_map_y"]["values"].as_array().unwrap().len(),
        121
    );
    assert!(cold["compensated_gcode"]
        .as_str()
        .unwrap()
        .contains("PRE-COMPENSATED"));
    assert!(cold["loops"]["precomp"]
        .as_str()
        .unwrap()
        .contains("active"));

    // Hot solve: simulated thermistors (+5 °C) + a perfect model fully compensates the drift.
    let hot = c.tool_ok(
        81,
        "solve_machine_twin",
        json!({
            "preset": "duet_home_made", "preset_toolpath": "exokey-clamp", "model_error_frac": 0.0, "map_n": 11,
            "thermal": { "spindle_c": 25.0, "gantry_c": 25.0, "bed_c": 25.0, "screw_c": 25.0, "reference_c": 20.0 }
        }),
    );
    // The centered exokey clamp path spans ~200 mm of Al travel (not the full 600 mm envelope
    // corner V81's unit check uses), so +5 °C gives ~23 µm peak drift here. The physical claim
    // is that a perfect model compensates whatever drift the path incurs -> residual ~0.
    assert!(
        hot["thermal_peak_um"].as_f64().unwrap() > 10.0,
        "{}",
        hot["thermal_peak_um"]
    );
    assert!(
        hot["stats"]["comp_rms_um"].as_f64().unwrap() < 1e-6,
        "{}",
        hot["stats"]
    );
    assert!(hot["loops"]["thermal"].as_str().unwrap().contains("active"));

    // Inline toolpath overrides the preset and re-solves to a small cutting-point count.
    let inline = c.tool_ok(
        82,
        "solve_machine_twin",
        json!({ "preset": "duet_home_made", "map_n": 11,
            "gcode": "G21\nG90\nG0 X100 Y100 Z5 F2200\nG1 Z-1 F110\nG1 X200 Y100 Z-1 F420\nG1 X200 Y200 Z-1 F420\n" }),
    );
    let n_inline = inline["stats"]["n_cutting"].as_u64().unwrap();
    assert!(
        n_inline > 0 && n_inline < 100,
        "expected a small inline path, got {n_inline}"
    );

    // Unknown preset is a tool error (isError), not a panic or a fabricated result.
    c.send(&json!({"jsonrpc": "2.0", "id": 83, "method": "tools/call",
        "params": {"name": "solve_machine_twin", "arguments": {"preset": "no_such_machine"}}}));
    let err = c.next_reply();
    assert_eq!(err["result"]["isError"].as_bool(), Some(true), "{err}");

    // 2026-11-25 bench anchor: duet-6061-surfacing flags Row 1 100%-WOC slot-ramp chatter + zig-zag
    // conventional nod banding, whereas duet-6061-finish (0.05 mm unidirectional -X climb) is clean.
    let surf = c.tool_ok(
        84,
        "solve_machine_twin",
        json!({ "preset": "duet_6061_surfacing", "preset_toolpath": "duet-6061-surfacing", "map_n": 11 }),
    );
    assert_eq!(
        surf["engagement"]["slot_ramp_moves"].as_u64(),
        Some(1),
        "{surf}"
    );
    assert_eq!(
        surf["engagement"]["open_step_chatter_moves"].as_u64(),
        Some(0),
        "{surf}"
    );
    assert!(
        surf["engagement"]["max_chatter_risk"].as_f64().unwrap() >= 1.0,
        "{surf}"
    );
    assert_eq!(
        surf["engagement"]["bidirectional_nod_risk"].as_bool(),
        Some(true),
        "{surf}"
    );

    let fin = c.tool_ok(
        85,
        "solve_machine_twin",
        json!({ "preset": "duet_6061_finish", "preset_toolpath": "duet-6061-finish", "map_n": 11 }),
    );
    assert_eq!(
        fin["engagement"]["chatter_hazard_moves"].as_u64(),
        Some(0),
        "{fin}"
    );
    assert_eq!(
        fin["engagement"]["conventional_cutting_mm"].as_f64(),
        Some(0.0),
        "{fin}"
    );
    assert_eq!(
        fin["engagement"]["bidirectional_nod_risk"].as_bool(),
        Some(false),
        "{fin}"
    );
}

#[test]
fn exokey_clamp_t29_material_and_brinelling_over_mcp() {
    let mut c = Client::spawn();
    c.initialize();
    let t29 =
        include_str!("../../../examples/case-studies/T29-exokey-dogbone-clamp-material-trade.fsm");
    c.tool_ok(90, "open", json!({ "doc": t29 }));

    let solved_g10 = c.tool_ok(91, "solve", json!({ "kind": "solve", "dofs": 30000 }));
    assert_eq!(solved_g10["status"], "ok", "{solved_g10}");
    let case_g10 = &solved_g10["single"]["cases"][0];
    let plate_g10 = &case_g10["material_summaries"][0];
    let hertz_g10 = &case_g10["hertz_reports"][0];
    assert_eq!(plate_g10["material_id"], "g10_fr4");
    assert_eq!(hertz_g10["brinells"], false);
    assert!((hertz_g10["p0_mpa"].as_f64().unwrap() - 145.4656).abs() < 0.2);

    let ver_g10 = c.tool_ok(92, "verify", json!({ "dofs": 30000 }));
    assert_eq!(ver_g10["verification"]["all_passed"], true, "{ver_g10}");

    // Swap plate material to Al 6061-T6 over MCP -> bowing drops, wedged Hertz brinells!
    c.tool_ok(93, "set_material", json!({ "material": "al6061_t6" }));
    let solved_6061 = c.tool_ok(94, "solve", json!({ "kind": "solve", "dofs": 30000 }));
    let case_6061 = &solved_6061["single"]["cases"][0];
    let plate_6061 = &case_6061["material_summaries"][0];
    let hertz_6061 = &case_6061["hertz_reports"][0];
    assert_eq!(plate_6061["material_id"], "al6061_t6");
    assert!(
        plate_6061["max_uz"].as_f64().unwrap() < plate_g10["max_uz"].as_f64().unwrap(),
        "expected Al 6061 bowing < G10 bowing"
    );
    assert_eq!(hertz_6061["brinells"], true);
    assert!(hertz_6061["yield_sf"].as_f64().unwrap() < 1.0);

    let ver_6061 = c.tool_ok(95, "verify", json!({ "dofs": 30000 }));
    assert_eq!(ver_6061["verification"]["all_passed"], false, "{ver_6061}");
}

#[test]
fn coupled_channel_porous_fill_and_fixed_point_over_mcp() {
    let mut c = Client::spawn();
    c.initialize();
    let t30 = include_str!("../../../examples/case-studies/T30-coupled-channel-3d-fixed-point.fsm");
    c.tool_ok(100, "open", json!({ "doc": t30 }));

    // 1. One-shot unified `porous_fill` channel evaluation over MCP
    let chan_1d = c.tool_ok(
        101,
        "analyze_sdf_channel",
        json!({
            "axis": "z",
            "passage_mode": "porous_fill",
            "stations": 17,
            "span_mm": [0.0, 48.0],
            "mass_flow_kg_s": 0.035
        }),
    );
    assert_eq!(
        chan_1d["report"]["passage_mode"], "porous_fill",
        "{chan_1d}"
    );
    let a_core = chan_1d["report"]["min_area_mm2"].as_f64().unwrap();
    let exact_a = std::f64::consts::PI * (14.0 * 14.0 - 9.0 * 9.0);
    assert!(
        (a_core - exact_a).abs() / exact_a < 0.015,
        "expected A_core ~ {exact_a}, got {a_core}"
    );
    assert!(
        chan_1d["report"]["stations"][0]["permeability_mm2"]
            .as_f64()
            .unwrap()
            > 0.0
    );

    // 2. Converged Aitken 3D-FEA <-> 1D fixed-point iteration over MCP
    let chan_fp = c.tool_ok(
        102,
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
            "dofs": 12000
        }),
    );
    let fp = &chan_fp["fixed_point"];
    assert_eq!(fp["converged"], true, "{chan_fp}");
    assert!(
        fp["final_wall_residual_c"].as_f64().unwrap() <= 0.02,
        "{fp}"
    );
    assert!(
        fp["energy_balance_rel_err"].as_f64().unwrap() < 0.015,
        "{fp}"
    );
    assert!(
        fp["max_clearance_change_um"].as_f64().unwrap() > 0.05,
        "{fp}"
    );

    // 3. Declarative `solve` + `verify` on T30 pass all 7 live contracts
    let solved = c.tool_ok(103, "solve", json!({ "kind": "solve", "dofs": 14000 }));
    assert_eq!(solved["status"], "ok", "{solved}");
    assert_eq!(solved["single"]["channel"]["converged"], true, "{solved}");

    let ver = c.tool_ok(104, "verify", json!({ "dofs": 14000 }));
    assert_eq!(ver["status"], "ok", "{ver}");
    assert_eq!(ver["verification"]["all_passed"], true, "{ver}");
}

#[test]
fn multi_project_sessions_and_save_roundtrip_over_mcp() {
    let mut c = Client::spawn();
    c.initialize();

    let tmp_dir =
        std::env::temp_dir().join(format!("fieldsmith-proto-sessions-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).unwrap();

    // Isolated named sessions do not overwrite each other in stdio mode
    c.tool_ok(
        110,
        "new_document",
        json!({ "session_id": "darter", "name": "DarterArm", "material": "petg" }),
    );
    c.tool_ok(
        111,
        "upsert_shape",
        json!({ "session_id": "darter", "id": "arm", "kind": "box", "size": [120.0, 14.0, 5.0] }),
    );
    c.tool_ok(
        112,
        "new_document",
        json!({ "session_id": "lr2021", "name": "Lr2021Case", "material": "al6061_t6" }),
    );
    c.tool_ok(
        113,
        "upsert_shape",
        json!({ "session_id": "lr2021", "id": "case", "kind": "box", "size": [32.0, 22.0, 8.0] }),
    );

    let insp_darter = c.tool_ok(114, "inspect", json!({ "session_id": "darter" }));
    assert_eq!(insp_darter["name"], "DarterArm");
    assert_eq!(insp_darter["material"], "petg");

    let insp_lr = c.tool_ok(115, "inspect", json!({ "session_id": "lr2021" }));
    assert_eq!(insp_lr["name"], "Lr2021Case");
    assert_eq!(insp_lr["material"], "al6061_t6");

    // Save `.fsm` and `.fsmz` to disk and reopen in a clean session
    let fsm_path = tmp_dir.join("darter-arm.fsm");
    let fsmz_path = tmp_dir.join("lr2021-case.fsmz");
    let saved_fsm = c.tool_ok(
        116,
        "save",
        json!({ "session_id": "darter", "path": fsm_path.display().to_string() }),
    );
    assert_eq!(saved_fsm["format"], "fsm");
    assert!(fsm_path.exists());

    let saved_fsmz = c.tool_ok(
        117,
        "save",
        json!({ "session_id": "lr2021", "path": fsmz_path.display().to_string() }),
    );
    assert_eq!(saved_fsmz["format"], "fsmz");
    assert!(fsmz_path.exists());

    let reopened = c.tool_ok(
        118,
        "open",
        json!({ "session_id": "verify_reload", "path": fsmz_path.display().to_string() }),
    );
    assert_eq!(reopened["name"], "Lr2021Case");
    assert_eq!(reopened["shapes"], 1);

    let listed = c.tool_ok(119, "manage_sessions", json!({ "action": "list" }));
    assert!(listed["count"].as_u64().unwrap() >= 3, "{listed}");

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn phase2_catalog_hertz_declarative_system_and_general_machine_twin_over_mcp() {
    let mut c = Client::spawn();
    c.initialize();

    // 1. Catalog discovery: list_materials & list_fixing_catalog
    let mats = c.tool_ok(120, "list_materials", json!({ "query": "al6061" }));
    assert!(mats["count"].as_u64().unwrap() >= 1, "{mats}");
    let all_mats = c.tool_ok(121, "list_materials", json!({}));
    assert!(all_mats["count"].as_u64().unwrap() >= 20, "{all_mats}");

    let fix_cat = c.tool_ok(122, "list_fixing_catalog", json!({ "size": "M3" }));
    assert_eq!(fix_cat["kinds"].as_array().unwrap().len(), 7);
    assert_eq!(fix_cat["sizes"].as_array().unwrap().len(), 1);
    assert_eq!(fix_cat["sizes"][0]["name"], "M3");

    // 2. Standalone Hertzian point & line contact checks (matching T29 Al 6061 socket-rim brinelling)
    let h_line = c.tool_ok(
        123,
        "evaluate_hertz_contact",
        json!({
            "mode": "line",
            "target_material": "al6061_t6",
            "indenter_material": "steel_10_9",
            "r_mm": 2.4,
            "hole_r_mm": 1.8,
            "force_n": 92.45,
            "wedge": 1.5
        }),
    );
    assert_eq!(h_line["mode"], "line");
    assert_eq!(h_line["brinells"], true, "{h_line}");
    assert!(h_line["indentation_mm"].as_f64().unwrap() > 0.0);
    assert!(h_line["normal_stiffness_n_per_mm"].as_f64().unwrap() > 0.0);

    let h_point = c.tool_ok(
        124,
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
    assert_eq!(h_point["mode"], "point");
    // Analytical Hertz sphere-on-flat: E* = E/(2(1-nu^2)) = 109890.11 MPa, a = (3*100*5/(4*E*))^(1/3) = 0.15055 mm
    let a = h_point["contact_half_width_or_radius_mm"].as_f64().unwrap();
    assert!((a - 0.15055).abs() < 1e-3, "got a={a}");

    // 3. Author declarative 0D coupled electro-thermal-structural system with 3D FEA surrogate lets!
    c.tool_ok(
        125,
        "new_document",
        json!({ "name": "DarterMotorArm", "material": "al7075" }),
    );
    c.tool_ok(
        126,
        "upsert_shape",
        json!({ "id": "arm", "kind": "box", "size": [100.0, 12.0, 6.0], "at": [50.0, 0.0, 0.0] }),
    );
    c.tool_ok(
        127,
        "add_region",
        json!({ "id": "root", "selectors": [{"shape": "arm", "face": "nx"}] }),
    );
    c.tool_ok(
        128,
        "add_region",
        json!({ "id": "tip", "selectors": [{"shape": "arm", "face": "px"}] }),
    );
    c.tool_ok(
        129,
        "add_support",
        json!({ "id": "fix_root", "region": "root", "fixed": [true, true, true] }),
    );
    c.tool_ok(
        130,
        "add_load",
        json!({ "id": "thrust", "region": "tip", "force": [0.0, 0.0, 25.0] }),
    );

    let sys_out = c.tool_ok(
        131,
        "upsert_system_block",
        json!({
            "id": "arm_electro_thermal_0d",
            "title": "0D Motor ESC Thermal + 3D Arm Mass/Modal Coupling",
            "sector": "Mechatronics",
            "nodes": 1,
            "extract_3d_lets": ["mass_g", "max_displacement", "mode_1_hz"],
            "dofs": 4000,
            "designs": [
                { "name": "i_phase", "nominal": 18.0, "bounds": [5.0, 45.0], "unit": "A" }
            ],
            "epistemics": [
                { "name": "r_th", "nominal": 2.2, "sigma": 0.25, "unit": "K/W" }
            ],
            "states": [
                { "name": "t_esc", "init": "60", "scale": 100.0, "unit": "C" }
            ],
            "aux": [
                { "name": "p_loss", "expr": "0.045 * i_phase * i_phase" },
                { "name": "thrust_n", "expr": "1.6 * i_phase" }
            ],
            "residuals": [
                { "state": "t_esc", "eq": "(t_esc - 25.0) / r_th - p_loss" }
            ],
            "objectives": [
                { "name": "esc_temp", "expr": "t_esc", "reduce": "value", "kind": "upper", "limit": 95.0, "unit": "C" },
                { "name": "arm_mass_ratio", "expr": "fea_mass_g / max(thrust_n, 1.0)", "reduce": "value", "kind": "minimize", "unit": "g/N" }
            ],
            "bindings": [
                { "target": "thrust", "attr": "force_z", "expr": "thrust_n" }
            ],
            "solve_now": true
        }),
    );
    assert_eq!(sys_out["system_id"], "arm_electro_thermal_0d", "{sys_out}");
    assert!(
        sys_out["injected_3d_lets"]["fea_mass_g"].as_f64().unwrap() > 10.0,
        "{sys_out}"
    );
    assert!(
        sys_out["injected_3d_lets"]["fea_mode1_hz"]
            .as_f64()
            .unwrap()
            > 50.0,
        "{sys_out}"
    );
    // T_esc = 25 + 2.2 * 0.045 * 18^2 = 57.076 C
    let t_esc = sys_out["solved"]["analysis"]["objectives"][0]
        .as_f64()
        .unwrap();
    assert!(
        (t_esc - 57.076).abs() < 1e-2,
        "expected 57.076 C, got {t_esc}"
    );

    // 4. General-purpose solve_machine_twin with partial overrides + workpiece_material shorthand
    let mt = c.tool_ok(
        132,
        "solve_machine_twin",
        json!({
            "preset": "generic_3axis_mill",
            "workpiece_material": "al7075",
            "tool": { "diameter_mm": 6.0, "stickout_mm": 22.0 },
            "cutting": { "ap_mm": 1.0, "fz_mm": 0.04 },
            "gcode": "G21\nG90\nM3 S12000\nG0 X20 Y20 Z5\nG1 Z-1 F150\nG1 X120 Y20 Z-1 F960\nG1 X120 Y80 Z-1 F960\n",
            "map_n": 11
        }),
    );
    assert!(
        mt["plant_name"].as_str().unwrap().contains("3-Axis"),
        "{mt}"
    );
    assert!(mt["stats"]["n_cutting"].as_u64().unwrap() > 0, "{mt}");
    assert!(
        mt["stats"]["improvement_pct"].as_f64().unwrap() > 50.0,
        "{mt}"
    );
}

#[test]
fn phase3_general_rf_antenna_matching_and_touchstone_over_mcp() {
    let mut c = Client::spawn();
    c.initialize();

    let tmp_dir = std::env::temp_dir().join(format!("fieldsmith-rf-proto-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).unwrap();

    // 1. 137.5 MHz VHF monopole whip (esp138d-re class) with enclosure detuning + auto_match + Touchstone
    let vhf = c.tool_ok(
        140,
        "solve_rf_antenna",
        json!({
            "topology": "monopole",
            "freq_center_mhz": 137.5,
            "ground_plane_radius_mm": 220.0,
            "environment": { "enclosure_standoff_mm": 40.0, "enclosure_conductivity_s_per_m": 2.5e7 },
            "include_touchstone": true,
            "auto_match": true
        }),
    );
    assert_eq!(vhf["report"]["topology"], "monopole", "{vhf}");
    assert!(
        vhf["touchstone_s1p"]
            .as_str()
            .unwrap()
            .contains("# MHZ S DB R"),
        "{vhf}"
    );
    let matched_s11 = vhf["auto_match"]["matched_report"]["s11_at_center_db"]
        .as_f64()
        .unwrap();
    assert!(
        matched_s11 < -15.0,
        "expected matched S11 < -15 dB, got {matched_s11}"
    );

    // 2. 915 MHz LR2021-ELRS / ISM Pi-network match of complex capacitive antenna load
    let matched = c.tool_ok(
        141,
        "match_rf_impedance",
        json!({
            "freq_mhz": 915.0,
            "z_load_ohm": [22.0, -35.0],
            "z_source_ohm": [50.0, 0.0],
            "topology": "pi",
            "q_target": 3.0,
            "q_inductor": 65.0,
            "q_capacitor": 400.0,
            "tolerance_pct": 5.0
        }),
    );
    assert_eq!(matched["recommended"]["topology"], "Pi");
    assert!(
        matched["recommended"]["s11_ideal_db"].as_f64().unwrap() < -40.0,
        "{matched}"
    );
    assert!(
        matched["recommended"]["s11_lossy_db"].as_f64().unwrap() < -18.0,
        "{matched}"
    );

    // 3. Export Touchstone .s1p to disk for a 2.44 GHz FR-4 microstrip patch and re-import with VNA anchoring
    let s1p_path = tmp_dir.join("patch-2440.s1p");
    let patch_spec = json!({
        "topology": "patch",
        "freq_center_mhz": 2440.0,
        "substrate_eps_r": 4.4,
        "substrate_h_mm": 1.6,
        "substrate_tan_d": 0.02
    });
    let exp = c.tool_ok(
        142,
        "export_touchstone",
        json!({
            "antenna": patch_spec,
            "format": "DB",
            "path": s1p_path.display().to_string()
        }),
    );
    assert_eq!(exp["ports"], 1);
    assert!(s1p_path.exists());

    let imp = c.tool_ok(
        143,
        "import_touchstone",
        json!({
            "path": s1p_path.display().to_string(),
            "anchor_antenna": patch_spec
        }),
    );
    assert_eq!(imp["dataset"]["ports"], 1);
    assert!(
        imp["anchor_comparison"]["rms_s11_err_db"].as_f64().unwrap() < 0.01,
        "{imp}"
    );

    let _ = std::fs::remove_dir_all(&tmp_dir);
}
