//! The MCP stdio server core (GOAL v0.4 section C, slice 2). Protocol logic is a pure
//! in-process function pair — [`Server::handle`] turns one request line into at most
//! one response line — so the verify tests drive the exact code path the binary runs.
//!
//! Tools are thin over the shared crates: documents open through [`load_doc`], edits
//! go through the typed document model, `solve` builds the same `{apiv, doc, question}`
//! request the one-shot verb accepts and calls [`respond`], and `export` runs the
//! [`export`] core. Same-result is then by construction, and V22 pins it.
//!
//! Protocol rules implemented here (MCP stdio, newline-delimited JSON-RPC 2.0):
//! `initialize`, `ping`, `tools/list`, `tools/call`; a notification carries no `id`,
//! so it produces no response; malformed JSON is `-32700` with a null id; an unknown
//! method is `-32601`. A tool that cannot do its work returns a result with
//! `isError: true` and a text message — tool errors are answers, not protocol errors.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use fieldsmith_api::schema::{QuestionSpec, APIV};
use fieldsmith_api::{b64, export, load_doc, missing_grids, question, respond};
use fieldsmith_core::channel::{
    analyze_sdf_channel as run_sdf_channel, bind_channel_bcs_to_region, ChannelAxis,
    ChannelFlowSpec, PassageMode,
};
use fieldsmith_core::declarative_system::DeclarativeCoupledSystem;
use fieldsmith_core::fsmz;
use fieldsmith_doc::clinching::ClinchingApplyRequest;
use fieldsmith_doc::command::{apply_doc_command, DocCommand};
use fieldsmith_doc::fixings::{
    extended_fixing_materials, fixing_sizes, FixingInsertRequest, FixingKind, FixingReconfigureSpec,
};
use fieldsmith_doc::sketch::{
    preset_sketch_template, solve_sketch as solve_sketch_doc, ParametricSketch,
    SketchFeatureRequest,
};
use fieldsmith_doc::system::DeclarativeSystem;
use fieldsmith_doc::{
    canonical_color, fsm, materials, Document, Family, FillMode, HertzContact, HxArrangement,
    HxFluid, HxSpec, LoadKind, MaterialRole, Node, NodeKind, ObserveSpec, Op, PlasticityLaw,
    ProfileVertex, Selector, Transform, UncertaintySpec,
};
use fieldsmith_solve::antenna::{
    analyze_drone_antenna, build_deadcat_drone_fsm, optimise_drone_antenna,
    DeadCatGeminiAntennaSystem, DroneAntennaDesignSpec, DroneAntennaTopology,
};
use fieldsmith_solve::candle_flame::SolarCandleIgnitionSystem;
use fieldsmith_solve::coupled_system::{
    AnnularSwirlSprayCombustorSystem, CoupledEngineeringSystem, DesignParameter, EngineConfig,
    MonolithicSystemEngine, NamedScenario, ObjectiveDescriptor, ObjectiveKind,
    RegenerativeCooledNozzleSystem, SystemAnalysisResult,
};
use fieldsmith_solve::fixings::FastenerFixingSystem;
use fieldsmith_solve::float_bath::{CffCase, FloatBathCoaterDesignSystem};
use fieldsmith_solve::rf::{
    analyze_rf_antenna, anchor_touchstone_to_antenna, design_impedance_match, format_touchstone,
    gamma_from_z, parse_touchstone, s11_db_from_gamma, vswr_from_gamma, z_from_gamma,
    RfAntennaSpec, RfMatchSpec, RfMatchTopology, TouchstoneFormat, TouchstonePoint, C64,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub mod http;

pub const PROTOCOL_VERSION: &str = "2024-11-05";
pub const SERVER_NAME: &str = "fieldsmith-mcp";

/// Start the embedded HTTP compute + MCP server on `127.0.0.1:{port_hint}` (pass `0` for an
/// OS-assigned ephemeral port) and return the bound TCP port, or `-1` on error.
/// Used by the Android F-Droid wrapper (`sh.fieldsmith.app`) to launch the in-process native
/// `arm64-v8a` / `x86_64` solver and COOP/COEP asset host.
#[no_mangle]
pub extern "C" fn fieldsmith_start_local_server(port_hint: u16) -> i32 {
    let ws_path = std::env::var("FIELDSMITH_WORKSPACE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir().join("fieldsmith-workspace.json"));
    let web_dir = std::env::var("FIELDSMITH_WEB_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from);
    let cfg = http::ServeConfig {
        bind_addr: format!("127.0.0.1:{port_hint}"),
        workspace_path: ws_path,
        web_dir,
    };
    match http::spawn_http_server(cfg) {
        Ok(srv) => i32::from(srv.local_addr().port()),
        Err(_) => -1,
    }
}

/// Android JNI entry point for `sh.fieldsmith.app.FieldsmithNativeBridge.startLocalServer(portHint: Int): Int`.
/// Uses primitive `jint` (`i32`) parameter and return types so no external `jni` crate is needed.
#[no_mangle]
pub extern "system" fn Java_sh_fieldsmith_app_FieldsmithNativeBridge_startLocalServer(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    port_hint: i32,
) -> i32 {
    let p = u16::try_from(port_hint.max(0)).unwrap_or(0);
    fieldsmith_start_local_server(p)
}

/// Shared workspace state persisted to `FIELDSMITH_WORKSPACE` (`.fieldsmith-workspace.json`)
/// when configured, enabling real-time synchronisation between MCP agents, REST API calls,
/// and the interactive Web 3D CAD + Coupled Multi-Physics Workbench.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SharedWorkspaceState {
    pub revision: u64,
    pub updated_at_ms: u64,
    pub actor: String,
    pub last_tool: String,
    pub doc_fsm: Option<String>,
    pub coupled_system_id: Option<String>,
    pub design_p: Option<Vec<f64>>,
    pub epistemic_theta: Option<Vec<f64>>,
    #[serde(default)]
    pub remote_compute_url: Option<String>,
    #[serde(default)]
    pub activity_log: Vec<Value>,
}

/// Sanitize a caller-supplied `session_id` into a safe, path-traversal-free identifier.
pub fn sanitize_session_id(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(96));
    for ch in raw.trim().chars() {
        if out.len() >= 96 {
            break;
        }
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    let trimmed = out.trim_start_matches('.').trim_matches('_');
    if trimmed.is_empty() {
        "default".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Resolve the persisted workspace `.json` file path for a given `(base_workspace, session_id, explicit_workspace)`.
///
/// - When `explicit_workspace` is provided: if it points to a directory (or lacks a `.json` suffix),
///   resolves to `<explicit_workspace>/.fieldsmith-workspace.json`; otherwise uses that exact file path.
/// - Otherwise when `base_workspace` is provided: `"default"` maps to `base_workspace` directly
///   (preserving backward compatibility with V63 / single-workspace callers), and any named
///   `session_id` maps to `<base_workspace_dir>/sessions/<sanitized_session_id>.json`.
/// - When both are `None` (pure in-memory stdio server): returns `None`.
pub fn resolve_session_workspace_path(
    base_workspace: Option<&Path>,
    session_id: Option<&str>,
    explicit_workspace: Option<&str>,
) -> Option<PathBuf> {
    if let Some(raw) = explicit_workspace.map(str::trim).filter(|s| !s.is_empty()) {
        let p = PathBuf::from(raw);
        let is_json = p
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("json"));
        if p.is_dir() || raw.ends_with('/') || raw.ends_with('\\') || !is_json {
            return Some(p.join(".fieldsmith-workspace.json"));
        }
        return Some(p);
    }
    let base = base_workspace?;
    let sid = session_id
        .map(sanitize_session_id)
        .unwrap_or_else(|| "default".to_string());
    if sid == "default" {
        Some(base.to_path_buf())
    } else {
        let parent = base
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        Some(parent.join("sessions").join(format!("{sid}.json")))
    }
}

#[derive(Clone, Default)]
struct SessionSlot {
    doc: Option<Document>,
    workspace_path: Option<PathBuf>,
    coupled_system_id: Option<String>,
    design_p: Option<Vec<f64>>,
    epistemic_theta: Option<Vec<f64>>,
    remote_compute_url: Option<String>,
}

pub struct Server {
    doc: Option<Document>,
    workspace_path: Option<PathBuf>,
    coupled_system_id: Option<String>,
    design_p: Option<Vec<f64>>,
    epistemic_theta: Option<Vec<f64>>,
    remote_compute_url: Option<String>,
    active_session_id: String,
    base_workspace_path: Option<PathBuf>,
    sessions: BTreeMap<String, SessionSlot>,
}

impl Server {
    pub fn new() -> Self {
        let workspace_path = std::env::var("FIELDSMITH_WORKSPACE")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from);
        let mut srv = Self {
            doc: None,
            workspace_path: workspace_path.clone(),
            coupled_system_id: None,
            design_p: None,
            epistemic_theta: None,
            remote_compute_url: None,
            active_session_id: "default".to_string(),
            base_workspace_path: workspace_path,
            sessions: BTreeMap::new(),
        };
        srv.load_workspace_if_present();
        srv
    }

    pub fn with_workspace(path: impl Into<PathBuf>) -> Self {
        let p = path.into();
        let mut srv = Self {
            doc: None,
            workspace_path: Some(p.clone()),
            coupled_system_id: None,
            design_p: None,
            epistemic_theta: None,
            remote_compute_url: None,
            active_session_id: "default".to_string(),
            base_workspace_path: Some(p),
            sessions: BTreeMap::new(),
        };
        srv.load_workspace_if_present();
        srv
    }

    /// Create a server rooted at `base_workspace` with an initial active named session and/or
    /// explicit project workspace path (used by the multi-project HTTP MCP daemon).
    pub fn with_session_workspace(
        base_workspace: impl Into<PathBuf>,
        session_id: Option<&str>,
        explicit_workspace: Option<&str>,
    ) -> Self {
        let base = base_workspace.into();
        let sid = session_id
            .filter(|s| !s.trim().is_empty())
            .map(sanitize_session_id)
            .unwrap_or_else(|| "default".to_string());
        let ws = resolve_session_workspace_path(Some(&base), Some(&sid), explicit_workspace);
        let mut srv = Self {
            doc: None,
            workspace_path: ws,
            coupled_system_id: None,
            design_p: None,
            epistemic_theta: None,
            remote_compute_url: None,
            active_session_id: sid,
            base_workspace_path: Some(base),
            sessions: BTreeMap::new(),
        };
        srv.load_workspace_if_present();
        srv
    }

    fn snapshot_active_slot(&self) -> SessionSlot {
        SessionSlot {
            doc: self.doc.clone(),
            workspace_path: self.workspace_path.clone(),
            coupled_system_id: self.coupled_system_id.clone(),
            design_p: self.design_p.clone(),
            epistemic_theta: self.epistemic_theta.clone(),
            remote_compute_url: self.remote_compute_url.clone(),
        }
    }

    fn apply_slot(&mut self, slot: SessionSlot) {
        self.doc = slot.doc;
        self.workspace_path = slot.workspace_path;
        self.coupled_system_id = slot.coupled_system_id;
        self.design_p = slot.design_p;
        self.epistemic_theta = slot.epistemic_theta;
        self.remote_compute_url = slot.remote_compute_url;
    }

    fn switch_session(&mut self, session_id: Option<&str>, explicit_workspace: Option<&str>) {
        let cur_id = self.active_session_id.clone();
        let cur_slot = self.snapshot_active_slot();
        self.sessions.insert(cur_id, cur_slot);

        let target_id = if let Some(sid) = session_id.filter(|s| !s.trim().is_empty()) {
            sanitize_session_id(sid)
        } else if let Some(wp) = explicit_workspace.filter(|s| !s.trim().is_empty()) {
            format!("ws_{}", sanitize_session_id(wp))
        } else {
            "default".to_string()
        };

        let resolved_ws = resolve_session_workspace_path(
            self.base_workspace_path.as_deref(),
            Some(&target_id),
            explicit_workspace,
        );
        let mut next = self.sessions.get(&target_id).cloned().unwrap_or_default();
        if resolved_ws.is_some() {
            next.workspace_path = resolved_ws;
        }
        self.active_session_id = target_id;
        self.apply_slot(next);
        self.load_workspace_if_present();
    }

    fn load_workspace_if_present(&mut self) {
        let Some(path) = &self.workspace_path else {
            return;
        };
        let Ok(raw) = std::fs::read_to_string(path) else {
            return;
        };
        let Ok(ws) = serde_json::from_str::<SharedWorkspaceState>(&raw) else {
            return;
        };
        if let Some(ref text) = ws.doc_fsm {
            if let Ok(d) = fsm::parse(text) {
                self.doc = Some(d);
            }
        }
        self.coupled_system_id = ws.coupled_system_id;
        self.design_p = ws.design_p;
        self.epistemic_theta = ws.epistemic_theta;
        self.remote_compute_url = ws.remote_compute_url;
    }

    fn save_workspace_after_tool(&mut self, tool_name: &str, summary: &str) {
        let Some(path) = &self.workspace_path else {
            return;
        };
        let mut ws = std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str::<SharedWorkspaceState>(&s).ok())
            .unwrap_or_default();
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        ws.revision += 1;
        ws.updated_at_ms = now_ms;
        ws.actor = "mcp-agent".to_string();
        ws.last_tool = tool_name.to_string();
        if let Some(ref d) = self.doc {
            ws.doc_fsm = Some(fsm::print(d));
        }
        if self.coupled_system_id.is_some() {
            ws.coupled_system_id = self.coupled_system_id.clone();
        }
        if self.design_p.is_some() {
            ws.design_p = self.design_p.clone();
        }
        if self.epistemic_theta.is_some() {
            ws.epistemic_theta = self.epistemic_theta.clone();
        }
        ws.remote_compute_url = self.remote_compute_url.clone();
        ws.activity_log.push(json!({
            "revision": ws.revision,
            "timestamp_ms": now_ms,
            "actor": "mcp-agent",
            "tool": tool_name,
            "summary": summary,
        }));
        if ws.activity_log.len() > 25 {
            let drain = ws.activity_log.len() - 25;
            ws.activity_log.drain(0..drain);
        }
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
        if let Ok(serialized) = serde_json::to_string_pretty(&ws) {
            let _ = std::fs::write(path, serialized);
        }
    }

    /// One request in, at most one response out. Returns `None` for notifications
    /// (messages without an `id`) and for blank lines.
    pub fn handle(&mut self, line: &str) -> Option<String> {
        if line.trim().is_empty() {
            return None;
        }
        let msg: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(_) => return Some(err_reply(Value::Null, -32700, "parse error")),
        };
        let obj = match msg.as_object() {
            Some(o) => o,
            None => return Some(err_reply(Value::Null, -32600, "invalid request")),
        };
        let id = obj.get("id").cloned();
        let method = match obj.get("method").and_then(Value::as_str) {
            Some(m) => m,
            None => {
                return Some(err_reply(
                    id.clone().unwrap_or(Value::Null),
                    -32600,
                    "invalid request",
                ))
            }
        };
        // A notification (no id) never gets a response — including an unknown one.
        let id = id?;

        let result = match method {
            "initialize" => Ok(json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {"tools": {}},
                "serverInfo": {"name": SERVER_NAME, "version": env!("CARGO_PKG_VERSION")},
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools": tools_catalog()})),
            "tools/call" => self.tools_call(obj.get("params")),
            _ => Err(json_err(-32601, "method not found")),
        };
        Some(match result {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string(),
            Err(error) => json!({"jsonrpc": "2.0", "id": id, "error": error}).to_string(),
        })
    }

    fn tools_call(&mut self, params: Option<&Value>) -> Result<Value, Value> {
        let params = params
            .and_then(Value::as_object)
            .ok_or_else(|| json_err(-32602, "tools/call needs params"))?;
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| json_err(-32602, "tools/call needs a tool name"))?;
        let args = params.get("arguments").cloned().unwrap_or(json!({}));
        match self.tool(name, args) {
            Ok(v) => Ok(json!({"content": [{"type": "text", "text": v.to_string()}]})),
            Err(message) => Ok(json!({
                "content": [{"type": "text", "text": message}],
                "isError": true,
            })),
        }
    }

    /// One tool. `Ok` is the tool's facts/artifact JSON (the tool result text);
    /// `Err` is the `isError: true` message string.
    fn tool(&mut self, name: &str, mut args: Value) -> Result<Value, String> {
        let mut prev_session: Option<(String, Option<PathBuf>)> = None;
        if name != "manage_sessions" {
            let call_sid = args
                .as_object_mut()
                .and_then(|m| m.remove("session_id"))
                .and_then(|v| v.as_str().map(str::to_string));
            let call_wp = args
                .as_object_mut()
                .and_then(|m| m.remove("workspace_path"))
                .and_then(|v| v.as_str().map(str::to_string));
            if call_sid.is_some() || call_wp.is_some() {
                prev_session = Some((self.active_session_id.clone(), self.workspace_path.clone()));
                self.switch_session(call_sid.as_deref(), call_wp.as_deref());
            } else {
                self.load_workspace_if_present();
            }
        } else {
            self.load_workspace_if_present();
        }
        let cal_apply = args.get("apply").and_then(Value::as_bool).unwrap_or(true);
        let hertz_persist = flag(&args, "persist_to_doc");
        let res = match name {
            "open" | "load_fsm" => self.open(args),
            "save" => self.save(args),
            "manage_sessions" => self.manage_sessions(args),
            "new_document" => self.new_document(args),
            "inspect" => self.inspect(args),
            "list_shapes" => self.list_shapes(args),
            "upsert_shape" | "add_primitive" => self.upsert_shape(args),
            "insert_fixing" => self.insert_fixing(args),
            "reconfigure_fixing" => self.reconfigure_fixing(args),
            "evaluate_fixing" => self.evaluate_fixing(args),
            "apply_clinching" => self.apply_clinching(args),
            "evaluate_clinching" => self.evaluate_clinching(args),
            "solve_sketch" => self.solve_sketch(args),
            "upsert_sketch" | "save_sketch" => self.upsert_sketch(args),
            "apply_sketch_feature" => self.apply_sketch_feature(args),
            "apply_doc_command" => self.exec_doc_command(args),
            "delete_entity" => self.delete_entity(args),
            "add_region" => self.add_region(args),
            "add_support" => self.add_support(args),
            "add_contact" => self.add_contact(args),
            "add_load" => self.add_load(args),
            "add_temperature" => self.add_temperature(args),
            "add_convection" => self.add_convection(args),
            "add_heatflux" => self.add_heatflux(args),
            "set_material" => self.set_material(args),
            "list_materials" => self.list_materials(args),
            "list_fixing_catalog" => self.list_fixing_catalog(args),
            "evaluate_hertz_contact" => self.evaluate_hertz_contact(args),
            "upsert_custom_material" => self.upsert_custom_material(args),
            "upsert_system_block" => self.upsert_system_block(args),
            "set_let" | "set_param" => self.set_let(args),
            "set_fill" => self.set_fill(args),
            "set_hx" => self.set_hx(args),
            "set_build" => self.set_build(args),
            "upsert_assert" => self.upsert_assert(args),
            "delete_assert" => self.delete_assert(args),
            "upsert_uncertainty" => self.upsert_uncertainty(args),
            "delete_uncertainty" => self.delete_uncertainty(args),
            "upsert_observe" => self.upsert_observe(args),
            "delete_observe" => self.delete_observe(args),
            "doc_text" | "export_fsm" => self.doc_text(args),
            "solve" | "solve_study" => self.solve(args),
            "transient_solve" => self.transient_solve(args),
            "verify" => self.verify(args),
            "sensitivity" => self.sensitivity(args),
            "uq" => self.uq(args),
            "calibrate" => self.calibrate(args),
            "optimise" | "optimize" => self.optimise(args),
            "analyze_sdf_channel" => self.analyze_sdf_channel(args),
            "export" => self.export(args),
            "list_coupled_systems" => self.list_coupled_systems(args),
            "solve_coupled_system" => self.solve_coupled_system(args),
            "optimise_coupled_system" => self.optimise_coupled_system(args),
            "solve_drone_antenna" => self.solve_drone_antenna(args),
            "optimise_drone_antenna" => self.optimise_drone_antenna(args),
            "solve_rf_antenna" => self.solve_rf_antenna(args),
            "match_rf_impedance" => self.match_rf_impedance(args),
            "import_touchstone" => self.import_touchstone(args),
            "export_touchstone" => self.export_touchstone(args),
            "solve_machine_twin" => self.solve_machine_twin(args),
            "discover_compute_peers" => self.discover_compute_peers(args),
            "connect_compute_peer" => self.connect_compute_peer(args),
            "disconnect_compute_peer" => self.disconnect_compute_peer(args),
            _ => Err(format!("unknown tool: {name}")),
        };
        if res.is_ok() {
            let is_mutating = matches!(
                name,
                "open"
                    | "load_fsm"
                    | "new_document"
                    | "upsert_shape"
                    | "add_primitive"
                    | "insert_fixing"
                    | "reconfigure_fixing"
                    | "apply_clinching"
                    | "upsert_sketch"
                    | "save_sketch"
                    | "apply_sketch_feature"
                    | "apply_doc_command"
                    | "delete_entity"
                    | "add_region"
                    | "add_support"
                    | "add_contact"
                    | "add_load"
                    | "add_temperature"
                    | "add_convection"
                    | "add_heatflux"
                    | "set_material"
                    | "upsert_custom_material"
                    | "upsert_system_block"
                    | "set_let"
                    | "set_param"
                    | "set_fill"
                    | "set_hx"
                    | "set_build"
                    | "upsert_assert"
                    | "delete_assert"
                    | "upsert_uncertainty"
                    | "delete_uncertainty"
                    | "upsert_observe"
                    | "delete_observe"
                    | "solve"
                    | "solve_study"
                    | "optimise"
                    | "optimize"
                    | "analyze_sdf_channel"
                    | "solve_coupled_system"
                    | "optimise_coupled_system"
                    | "solve_drone_antenna"
                    | "optimise_drone_antenna"
                    | "connect_compute_peer"
                    | "disconnect_compute_peer"
            ) || (name == "calibrate" && cal_apply)
                || (name == "evaluate_hertz_contact" && hertz_persist);
            if is_mutating {
                self.save_workspace_after_tool(name, &format!("Executed MCP tool `{name}`"));
            }
        }
        let active_key = self.active_session_id.clone();
        let active_snap = self.snapshot_active_slot();
        self.sessions.insert(active_key, active_snap);
        if let Some((prev_id, prev_ws)) = prev_session {
            let slot = self.sessions.get(&prev_id).cloned().unwrap_or(SessionSlot {
                workspace_path: prev_ws,
                ..Default::default()
            });
            self.active_session_id = prev_id;
            self.apply_slot(slot);
        }
        res
    }

    fn doc(&self) -> Result<&Document, String> {
        match &self.doc {
            Some(d) => Ok(d),
            None => Err(
                "no document open — call `open` with doc (.fsm text) or docz \
                         (base64 .fsmz) first"
                    .into(),
            ),
        }
    }

    /// Open the session's document from `.fsm` text (`doc`/`fsm`), base64 `.fsmz` (`docz`),
    /// or a local repository file `path` (`.fsm` or `.fsmz`).
    fn open(&mut self, args: Value) -> Result<Value, String> {
        let doc = args
            .get("doc")
            .or_else(|| args.get("fsm"))
            .and_then(Value::as_str);
        let docz = args.get("docz").and_then(Value::as_str);
        let file_path = args
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let (d, opened_path) = if let Some(p) = file_path {
            if doc.is_some() || docz.is_some() {
                return Err("open: pass exactly one of doc/fsm, docz, or path".into());
            }
            let pb = PathBuf::from(p);
            let is_fsmz = pb
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("fsmz"));
            let loaded = if is_fsmz {
                let bytes = std::fs::read(&pb)
                    .map_err(|e| format!("open: failed to read {}: {e}", pb.display()))?;
                let encoded = b64::encode(&bytes);
                load_doc(None, Some(&encoded))?
            } else {
                let text = std::fs::read_to_string(&pb)
                    .map_err(|e| format!("open: failed to read {}: {e}", pb.display()))?;
                load_doc(Some(&text), None)?
            };
            (loaded, Some(pb.display().to_string()))
        } else {
            if doc.is_none() && docz.is_none() {
                return Err(
                    "open: pass exactly one of doc/fsm (.fsm text), docz (base64 .fsmz), or path"
                        .into(),
                );
            }
            (load_doc(doc, docz)?, None)
        };

        let mut summary = doc_summary(&d);
        if let Some(p) = opened_path {
            summary["path"] = json!(p);
        }
        self.doc = Some(d);
        Ok(summary)
    }

    /// Save the active session's `.fsm` (or `.fsmz` archive) to a caller-specified `path` on disk.
    fn save(&mut self, args: Value) -> Result<Value, String> {
        let d = self.doc()?;
        let path_str = text_field("path", &args)?;
        let trimmed = path_str.trim();
        if trimmed.is_empty() {
            return Err("save: path must not be empty".into());
        }
        let pb = PathBuf::from(trimmed);
        let fmt_arg = args
            .get("format")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase());
        let format = match fmt_arg.as_deref() {
            Some("fsmz") => "fsmz",
            Some("fsm") => "fsm",
            Some(other) => {
                return Err(format!(
                    "save: invalid format {other:?} (expected \"fsm\" or \"fsmz\")"
                ))
            }
            None => {
                if pb
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("fsmz"))
                {
                    "fsmz"
                } else {
                    "fsm"
                }
            }
        };
        let create_dirs = args
            .get("create_dirs")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        if create_dirs {
            if let Some(parent) = pb.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent).map_err(|e| {
                        format!(
                            "save: failed to create parent directory {}: {e}",
                            parent.display()
                        )
                    })?;
                }
            }
        }
        let bytes = if format == "fsmz" {
            let packed = fsmz::save(d)?;
            std::fs::write(&pb, &packed)
                .map_err(|e| format!("save: failed to write {}: {e}", pb.display()))?;
            packed.len()
        } else {
            let text = fsm::print(d);
            std::fs::write(&pb, text.as_bytes())
                .map_err(|e| format!("save: failed to write {}: {e}", pb.display()))?;
            text.len()
        };
        Ok(json!({
            "path": pb.display().to_string(),
            "format": format,
            "bytes": bytes,
            "session_id": self.active_session_id,
            "name": d.name,
            "shapes": d.node_ids().len(),
            "problems": d.validate(),
        }))
    }

    /// List, inspect, switch, or delete isolated multi-project MCP sessions.
    fn manage_sessions(&mut self, args: Value) -> Result<Value, String> {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("list")
            .trim()
            .to_ascii_lowercase();
        let req_sid = args
            .get("session_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let req_wp = args
            .get("workspace_path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        match action.as_str() {
            "use" | "switch" | "select" => {
                if req_sid.is_none() && req_wp.is_none() {
                    return Err(
                        "manage_sessions(use): pass session_id and/or workspace_path".into(),
                    );
                }
                self.switch_session(req_sid, req_wp);
                Ok(json!({
                    "action": "use",
                    "session_id": self.active_session_id,
                    "workspace_path": self.workspace_path.as_ref().map(|p| p.display().to_string()),
                    "has_doc": self.doc.is_some(),
                    "doc_name": self.doc.as_ref().map(|d| d.name.clone()),
                }))
            }
            "current" | "status" => Ok(json!({
                "session_id": self.active_session_id,
                "workspace_path": self.workspace_path.as_ref().map(|p| p.display().to_string()),
                "has_doc": self.doc.is_some(),
                "doc_name": self.doc.as_ref().map(|d| d.name.clone()),
                "coupled_system_id": self.coupled_system_id,
                "remote_compute_url": self.remote_compute_url,
            })),
            "delete" | "clear" => {
                let sid = req_sid
                    .map(sanitize_session_id)
                    .ok_or_else(|| "manage_sessions(delete): missing session_id".to_string())?;
                let removed_mem = self.sessions.remove(&sid).is_some();
                let mut removed_disk = false;
                if let Some(ws) = resolve_session_workspace_path(
                    self.base_workspace_path.as_deref(),
                    Some(&sid),
                    req_wp,
                ) {
                    if ws.exists() && std::fs::remove_file(&ws).is_ok() {
                        removed_disk = true;
                    }
                }
                if self.active_session_id == sid {
                    self.doc = None;
                    self.coupled_system_id = None;
                    self.design_p = None;
                    self.epistemic_theta = None;
                    self.remote_compute_url = None;
                }
                Ok(json!({
                    "action": "delete",
                    "session_id": sid,
                    "removed_memory": removed_mem,
                    "removed_disk": removed_disk,
                }))
            }
            "list" => {
                let mut listed: BTreeMap<String, Value> = BTreeMap::new();
                // Current active session
                listed.insert(
                    self.active_session_id.clone(),
                    json!({
                        "session_id": self.active_session_id,
                        "active": true,
                        "workspace_path": self.workspace_path.as_ref().map(|p| p.display().to_string()),
                        "has_doc": self.doc.is_some(),
                        "doc_name": self.doc.as_ref().map(|d| d.name.clone()),
                    }),
                );
                // Other in-memory sessions
                for (sid, slot) in &self.sessions {
                    listed.entry(sid.clone()).or_insert_with(|| {
                        json!({
                            "session_id": sid,
                            "active": sid == &self.active_session_id,
                            "workspace_path": slot.workspace_path.as_ref().map(|p| p.display().to_string()),
                            "has_doc": slot.doc.is_some(),
                            "doc_name": slot.doc.as_ref().map(|d| d.name.clone()),
                        })
                    });
                }
                // Persisted session files on disk
                if let Some(ref base) = self.base_workspace_path {
                    if base.exists() {
                        if let Ok(raw) = std::fs::read_to_string(base) {
                            if let Ok(ws) = serde_json::from_str::<SharedWorkspaceState>(&raw) {
                                listed.entry("default".to_string()).or_insert_with(|| {
                                    json!({
                                        "session_id": "default",
                                        "active": self.active_session_id == "default",
                                        "workspace_path": base.display().to_string(),
                                        "revision": ws.revision,
                                        "updated_at_ms": ws.updated_at_ms,
                                        "last_tool": ws.last_tool,
                                        "has_doc": ws.doc_fsm.is_some(),
                                    })
                                });
                            }
                        }
                    }
                    let sessions_dir = base
                        .parent()
                        .filter(|p| !p.as_os_str().is_empty())
                        .unwrap_or_else(|| Path::new("."))
                        .join("sessions");
                    if let Ok(rd) = std::fs::read_dir(&sessions_dir) {
                        for entry in rd.flatten() {
                            let p = entry.path();
                            if p.extension().and_then(|e| e.to_str()) != Some("json") {
                                continue;
                            }
                            let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
                                continue;
                            };
                            if let Ok(raw) = std::fs::read_to_string(&p) {
                                if let Ok(ws) = serde_json::from_str::<SharedWorkspaceState>(&raw) {
                                    listed.insert(
                                        stem.to_string(),
                                        json!({
                                            "session_id": stem,
                                            "active": self.active_session_id == stem,
                                            "workspace_path": p.display().to_string(),
                                            "revision": ws.revision,
                                            "updated_at_ms": ws.updated_at_ms,
                                            "last_tool": ws.last_tool,
                                            "has_doc": ws.doc_fsm.is_some(),
                                        }),
                                    );
                                }
                            }
                        }
                    }
                }
                let sessions: Vec<Value> = listed.into_values().collect();
                Ok(json!({
                    "active_session_id": self.active_session_id,
                    "count": sessions.len(),
                    "sessions": sessions,
                }))
            }
            other => Err(format!(
                "manage_sessions: unknown action {other:?} (expected list|current|use|delete)"
            )),
        }
    }

    /// Reset workspace to a clean .fsm document with optional name and material.
    fn new_document(&mut self, args: Value) -> Result<Value, String> {
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("Untitled")
            .to_string();
        let material = args
            .get("material")
            .and_then(Value::as_str)
            .unwrap_or("petg")
            .to_string();
        let d = Document {
            name,
            material,
            ..Default::default()
        };
        let summary = doc_summary(&d);
        self.doc = Some(d);
        Ok(summary)
    }

    fn inspect(&mut self, _args: Value) -> Result<Value, String> {
        let d = self.doc()?;
        let fill = json!(d.fill);
        Ok(json!({
            "name": d.name,
            "material": d.material,
            "coupled_system": d.coupled_system,
            "system_block": d.system_block,
            "asserts": d.asserts,
            "uncertainties": d.uncertainties,
            "observations": d.observations,
            "lets": d.lets,
            "sketches": d.sketches,
            "sketch_features": d.sketch_features,
            "custom_materials": d.custom_materials,
            "fill": fill,
            "hx": d.hx,
            "solve": d.solve,
            "regions": d.regions,
            "supports": d.supports,
            "contacts": d.contacts,
            "loads": d.loads,
            "temperatures": d.temperatures,
            "convections": d.convections,
            "heat_fluxes": d.heat_fluxes,
            "missing_grids": missing_grids(d),
            "problems": d.validate(),
        }))
    }

    fn add_region(&mut self, args: Value) -> Result<Value, String> {
        let selectors: Vec<Selector> = field("selectors", &args)?;
        let id = args.get("id").and_then(Value::as_str).map(str::to_string);
        let d = self.doc.as_mut().ok_or(NO_DOC)?;
        let out = apply_doc_command(d, DocCommand::UpsertRegion { id, selectors })?;
        Ok(json!({"added": out.entity_id, "problems": out.problems}))
    }

    fn add_support(&mut self, args: Value) -> Result<Value, String> {
        let region = text_field("region", &args)?;
        let fixed: [bool; 3] = field("fixed", &args)?;
        let id = args.get("id").and_then(Value::as_str).map(str::to_string);
        let d = self.doc.as_mut().ok_or(NO_DOC)?;
        let out = apply_doc_command(d, DocCommand::UpsertSupport { id, region, fixed })?;
        Ok(json!({"added": out.entity_id, "problems": out.problems}))
    }

    fn add_contact(&mut self, args: Value) -> Result<Value, String> {
        let region = text_field("region", &args)?;
        let id = args.get("id").and_then(Value::as_str).map(str::to_string);
        let normal: Option<[f64; 3]> = match args.get("normal") {
            Some(v) if !v.is_null() => Some(
                serde_json::from_value(v.clone())
                    .map_err(|e| format!("add_contact normal: {e}"))?,
            ),
            _ => None,
        };
        let k = args.get("k").and_then(Value::as_f64);
        let gap = args.get("gap").and_then(Value::as_f64);
        let case = args
            .get("case")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let d = self.doc.as_mut().ok_or(NO_DOC)?;
        let out = apply_doc_command(
            d,
            DocCommand::UpsertContact {
                id,
                region,
                normal,
                k,
                gap,
                case,
            },
        )?;
        Ok(json!({"added": out.entity_id, "problems": out.problems}))
    }

    fn add_load(&mut self, args: Value) -> Result<Value, String> {
        let region = text_field("region", &args)?;
        let case = Some(case_or_default(&args, "Load 1"));
        let pressure_fn = args
            .get("pressure_fn")
            .or_else(|| args.get("expr"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let kind: LoadKind = if args.get("kind").is_some() {
            field("kind", &args)?
        } else if let Some(n) = args
            .get("preload")
            .or_else(|| args.get("newtons"))
            .and_then(Value::as_f64)
        {
            let axis: [f64; 3] = args
                .get("axis")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or([0.0; 3]);
            LoadKind::Preload { newtons: n, axis }
        } else if args.get("pressure").is_some()
            || args.get("mpa").is_some()
            || pressure_fn.is_some()
        {
            let p = args
                .get("pressure")
                .or_else(|| args.get("mpa"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            LoadKind::Pressure {
                mpa: p,
                expr: pressure_fn,
            }
        } else if let Some(v) = args
            .get("force")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
        {
            LoadKind::Force { vector: v }
        } else {
            return Err(
                "add_load: missing kind (or force / pressure / pressure_fn / preload)".into(),
            );
        };
        let id = args.get("id").and_then(Value::as_str).map(str::to_string);
        let d = self.doc.as_mut().ok_or(NO_DOC)?;
        let out = apply_doc_command(
            d,
            DocCommand::UpsertLoad {
                id,
                region,
                case,
                kind,
            },
        )?;
        Ok(json!({"added": out.entity_id, "problems": out.problems}))
    }

    fn add_temperature(&mut self, args: Value) -> Result<Value, String> {
        let region = text_field("region", &args)?;
        let expr = args
            .get("temp_fn")
            .or_else(|| args.get("expr"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let celsius = match args
            .get("celsius")
            .or_else(|| args.get("temp"))
            .and_then(Value::as_f64)
        {
            Some(v) => v,
            None if expr.is_some() => 0.0,
            None => return Err("add_temperature: missing celsius (or temp_fn)".into()),
        };
        let case = Some(case_or_default(&args, "Thermal 1"));
        let id = args.get("id").and_then(Value::as_str).map(str::to_string);
        let d = self.doc.as_mut().ok_or(NO_DOC)?;
        let out = apply_doc_command(
            d,
            DocCommand::UpsertTemperature {
                id,
                region,
                celsius,
                expr,
                case,
            },
        )?;
        Ok(json!({"added": out.entity_id, "problems": out.problems}))
    }

    fn add_convection(&mut self, args: Value) -> Result<Value, String> {
        let region = text_field("region", &args)?;
        let h_expr = args
            .get("h_fn")
            .or_else(|| args.get("h_expr"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let t_inf_expr = args
            .get("tinf_fn")
            .or_else(|| args.get("t_inf_fn"))
            .or_else(|| args.get("t_inf_expr"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let h = match args.get("h").and_then(Value::as_f64) {
            Some(v) => v,
            None if h_expr.is_some() => 0.0,
            None => return Err("add_convection: missing h (or h_fn)".into()),
        };
        let t_inf = match args
            .get("t_inf")
            .or_else(|| args.get("tinf"))
            .and_then(Value::as_f64)
        {
            Some(v) => v,
            None if t_inf_expr.is_some() => 0.0,
            None => return Err("add_convection: missing t_inf/tinf (or tinf_fn)".into()),
        };
        let case = Some(case_or_default(&args, "Thermal 1"));
        let id = args.get("id").and_then(Value::as_str).map(str::to_string);
        let d = self.doc.as_mut().ok_or(NO_DOC)?;
        let out = apply_doc_command(
            d,
            DocCommand::UpsertConvection {
                id,
                region,
                h,
                t_inf,
                h_expr,
                t_inf_expr,
                case,
            },
        )?;
        Ok(json!({"added": out.entity_id, "problems": out.problems}))
    }

    fn add_heatflux(&mut self, args: Value) -> Result<Value, String> {
        let region = text_field("region", &args)?;
        let expr = args
            .get("q_fn")
            .or_else(|| args.get("expr"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let q = match args.get("q").and_then(Value::as_f64) {
            Some(v) => v,
            None if expr.is_some() => 0.0,
            None => return Err("add_heatflux: missing q (or q_fn)".into()),
        };
        let case = Some(case_or_default(&args, "Thermal 1"));
        let id = args.get("id").and_then(Value::as_str).map(str::to_string);
        let d = self.doc.as_mut().ok_or(NO_DOC)?;
        let out = apply_doc_command(
            d,
            DocCommand::UpsertHeatFlux {
                id,
                region,
                q,
                expr,
                case,
            },
        )?;
        Ok(json!({"added": out.entity_id, "problems": out.problems}))
    }

    fn set_material(&mut self, args: Value) -> Result<Value, String> {
        let material = text_field("material", &args)?;
        let node = args
            .get("node")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let d = self.doc.as_mut().ok_or(NO_DOC)?;
        let out = apply_doc_command(
            d,
            DocCommand::SetMaterial {
                material: material.clone(),
                node: node.clone(),
            },
        )?;
        if let Some(n) = node {
            Ok(json!({"node": n, "material": material, "problems": out.problems}))
        } else {
            Ok(json!({"material": material, "problems": out.problems}))
        }
    }

    /// List built-in engineering materials, extended fastener/aerospace materials, and any
    /// `custommaterial` entries in the active session document, with optional `query`/`role` filters.
    fn list_materials(&mut self, args: Value) -> Result<Value, String> {
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let role_filter = args
            .get("role")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let include_extended = args
            .get("include_extended")
            .and_then(Value::as_bool)
            .unwrap_or(true);

        let mut rows: Vec<Value> = Vec::new();
        let mut seen = std::collections::HashSet::new();

        let push_mat = |rows: &mut Vec<Value>,
                        seen: &mut std::collections::HashSet<String>,
                        m: &materials::Material,
                        catalog: &str| {
            if !seen.insert(m.id.clone()) {
                return;
            }
            if let Some(ref rf) = role_filter {
                let role_str = match m.role {
                    MaterialRole::Structural => "structural",
                    MaterialRole::Fluid => "fluid",
                };
                if role_str != rf {
                    return;
                }
            }
            if let Some(ref q) = query {
                let hay = format!("{} {} {}", m.id, m.name, m.source).to_ascii_lowercase();
                if !hay.contains(q) {
                    return;
                }
            }
            let mut v = serde_json::to_value(m).unwrap_or_else(|_| json!({}));
            if let Some(obj) = v.as_object_mut() {
                obj.insert("catalog".to_string(), json!(catalog));
            }
            rows.push(v);
        };

        if let Some(ref d) = self.doc {
            for m in &d.custom_materials {
                push_mat(&mut rows, &mut seen, m, "document_custom");
            }
        }
        for m in materials::library() {
            push_mat(&mut rows, &mut seen, &m, "builtin");
        }
        if include_extended {
            for m in extended_fixing_materials() {
                push_mat(&mut rows, &mut seen, &m, "extended_fixing");
            }
        }
        Ok(json!({
            "count": rows.len(),
            "materials": rows,
        }))
    }

    /// List built-in fastener, washer, nut, and snap-fit catalog families, standard metric sizes
    /// (`M2.5`–`M8`), placement modes, nut types, and fastener hardware materials.
    fn list_fixing_catalog(&mut self, args: Value) -> Result<Value, String> {
        let size_filter = args
            .get("size")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty());
        let kind_filter = args
            .get("kind")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());

        let kinds: Vec<Value> = FixingKind::ALL
            .iter()
            .filter(|k| {
                kind_filter.as_ref().is_none_or(|f| {
                    k.id().contains(f) || k.label().to_ascii_lowercase().contains(f)
                })
            })
            .map(|k| {
                json!({
                    "id": k.id(),
                    "label": k.label(),
                    "is_bolt_or_screw": k.is_bolt_or_screw(),
                })
            })
            .collect();

        let sizes: Vec<Value> = fixing_sizes()
            .into_iter()
            .filter(|s| {
                size_filter
                    .as_ref()
                    .is_none_or(|f| s.name.to_ascii_uppercase() == *f)
            })
            .map(|s| serde_json::to_value(s).unwrap_or_else(|_| json!({})))
            .collect();

        let fastener_materials: Vec<Value> = extended_fixing_materials()
            .into_iter()
            .map(|m| {
                json!({
                    "id": m.id,
                    "name": m.name,
                    "e_mpa": m.e,
                    "nu": m.nu,
                    "yield_mpa": m.yield_strength,
                    "density_g_cm3": m.density,
                })
            })
            .collect();

        Ok(json!({
            "kinds": kinds,
            "sizes": sizes,
            "placement_modes": ["edge", "center", "flange_4_corners", "bolt_circle", "sketch_points"],
            "associated_nuts": ["none", "hex_nut", "nyloc_nut"],
            "fastener_materials": fastener_materials,
        }))
    }

    /// Evaluate closed-form Hertzian elastic contact stress, subsurface Tresca shear, elastic
    /// indentation approach, linearized contact stiffness, and brinelling safety factors for
    /// point (sphere-on-flat/sphere/socket) or line (cylinder-on-flat/socket-rim) contacts.
    fn evaluate_hertz_contact(&mut self, args: Value) -> Result<Value, String> {
        let lookup_mat = |doc: Option<&Document>, id: &str| -> Option<materials::Material> {
            if let Some(d) = doc {
                if let Some(m) = materials::find(d, id) {
                    return Some(m);
                }
            } else if let Some(m) = materials::library().into_iter().find(|m| m.id == id) {
                return Some(m);
            }
            extended_fixing_materials()
                .into_iter()
                .find(|m| m.id.eq_ignore_ascii_case(id))
        };

        let target_mat_id = args
            .get("target_material")
            .or_else(|| args.get("mat"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let indenter_mat_id = args
            .get("indenter_material")
            .or_else(|| args.get("indenter"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let target_mat = match target_mat_id {
            Some("part") | None => self
                .doc
                .as_ref()
                .and_then(|d| lookup_mat(Some(d), &d.material)),
            Some(id) => Some(lookup_mat(self.doc.as_ref(), id).ok_or_else(|| {
                format!("evaluate_hertz_contact: unknown target_material {id:?}")
            })?),
        };
        let indenter_mat = match indenter_mat_id {
            Some(id) => Some(lookup_mat(self.doc.as_ref(), id).ok_or_else(|| {
                format!("evaluate_hertz_contact: unknown indenter_material {id:?}")
            })?),
            None => None,
        };

        let e_t = args
            .get("e_target_mpa")
            .and_then(Value::as_f64)
            .or_else(|| target_mat.as_ref().map(|m| m.e))
            .ok_or_else(|| {
                "evaluate_hertz_contact: supply target_material or e_target_mpa".to_string()
            })?;
        let nu_t = args
            .get("nu_target")
            .and_then(Value::as_f64)
            .or_else(|| target_mat.as_ref().map(|m| m.nu))
            .unwrap_or(0.30);
        let sy_t = args
            .get("yield_target_mpa")
            .and_then(Value::as_f64)
            .or_else(|| target_mat.as_ref().map(|m| m.yield_strength))
            .unwrap_or(250.0);

        let e_i = args
            .get("e_indenter_mpa")
            .and_then(Value::as_f64)
            .or_else(|| indenter_mat.as_ref().map(|m| m.e))
            .unwrap_or(210_000.0);
        let nu_i = args
            .get("nu_indenter")
            .and_then(Value::as_f64)
            .or_else(|| indenter_mat.as_ref().map(|m| m.nu))
            .unwrap_or(0.29);

        if !(e_t.is_finite() && e_t > 0.0 && e_i.is_finite() && e_i > 0.0) {
            return Err("evaluate_hertz_contact: moduli must be positive finite numbers".into());
        }

        let force_n = args
            .get("force_n")
            .or_else(|| args.get("force"))
            .and_then(Value::as_f64)
            .ok_or_else(|| "evaluate_hertz_contact: missing force_n".to_string())?;
        if !(force_n.is_finite() && force_n > 0.0) {
            return Err(format!(
                "evaluate_hertz_contact: force_n must be > 0 (got {force_n})"
            ));
        }
        let wedge = args
            .get("wedge")
            .and_then(Value::as_f64)
            .unwrap_or(1.0)
            .max(1e-9);
        let f_wedge = force_n * wedge;

        // Effective radius: direct `r_mm` / `r` OR `1/R_eff = 1/r1_mm + 1/r2_mm` (r2_mm < 0 = concave)
        let r_eff = if let Some(r1) = args.get("r1_mm").and_then(Value::as_f64) {
            if !(r1.is_finite() && r1 > 0.0) {
                return Err("evaluate_hertz_contact: r1_mm must be > 0".into());
            }
            if let Some(r2) = args.get("r2_mm").and_then(Value::as_f64) {
                let inv_r = (1.0 / r1) + (1.0 / r2);
                if !(inv_r.is_finite() && inv_r > 0.0) {
                    return Err(format!(
                        "evaluate_hertz_contact: non-positive effective curvature 1/r1 + 1/r2 (r1={r1}, r2={r2})"
                    ));
                }
                1.0 / inv_r
            } else {
                r1
            }
        } else {
            args.get("r_mm")
                .or_else(|| args.get("r"))
                .and_then(Value::as_f64)
                .filter(|&v| v.is_finite() && v > 0.0)
                .ok_or_else(|| {
                    "evaluate_hertz_contact: supply positive r_mm (or r1_mm [+ r2_mm])".to_string()
                })?
        };

        let hole_r = args
            .get("hole_r_mm")
            .or_else(|| args.get("hole_r"))
            .and_then(Value::as_f64)
            .filter(|&v| v.is_finite() && v > 0.0);
        let explicit_len = args
            .get("length_mm")
            .or_else(|| args.get("length"))
            .and_then(Value::as_f64)
            .filter(|&v| v.is_finite() && v > 0.0);
        let line_len = hole_r
            .map(|hr| 2.0 * std::f64::consts::PI * hr)
            .or(explicit_len);
        let mode_req = args.get("mode").and_then(Value::as_str);
        let is_line = match mode_req {
            Some("line") => {
                if line_len.is_none() {
                    return Err(
                        "evaluate_hertz_contact: mode='line' requires length_mm or hole_r_mm"
                            .into(),
                    );
                }
                true
            }
            Some("point") => false,
            Some(other) => {
                return Err(format!(
                    "evaluate_hertz_contact: invalid mode {other:?} (expected point|line)"
                ))
            }
            None => line_len.is_some(),
        };

        let denom = (1.0 - nu_i * nu_i) / e_i + (1.0 - nu_t * nu_t) / e_t;
        let e_star = 1.0 / denom.max(1e-18);

        let (
            mode,
            half_w_or_a,
            contact_area,
            p0,
            p0_wedge,
            p_mean,
            tau_max,
            z_tau_max,
            delta_mm,
            k_n_n_per_mm,
        ) = if is_line {
            let len = line_len.unwrap();
            let fp_nom = force_n / len;
            let fp_wedge = f_wedge / len;
            let p0 = (fp_nom * e_star / (std::f64::consts::PI * r_eff)).sqrt();
            let p0_w = (fp_wedge * e_star / (std::f64::consts::PI * r_eff)).sqrt();
            let b = (4.0 * fp_nom * r_eff / (std::f64::consts::PI * e_star)).sqrt();
            let area = 2.0 * b * len;
            let p_mean = (std::f64::consts::PI / 4.0) * p0_w;
            let tau_max = 0.30 * p0_w;
            let z_tau = 0.78 * b;
            // Johnson / Roark elastic approach for cylinder-on-half-space
            let log_term = (4.0 * r_eff / b.max(1e-12)).max(2.0).ln() - 0.5;
            let delta = (2.0 * fp_nom / (std::f64::consts::PI * e_star)) * log_term.max(0.1);
            let k_n = force_n / delta.max(1e-12);
            (
                "line", b, area, p0, p0_w, p_mean, tau_max, z_tau, delta, k_n,
            )
        } else {
            let a = (3.0 * force_n * r_eff / (4.0 * e_star)).cbrt();
            let p0 = (6.0 * force_n * e_star * e_star
                / (std::f64::consts::PI.powi(3) * r_eff * r_eff))
                .cbrt();
            let p0_w = (6.0 * f_wedge * e_star * e_star
                / (std::f64::consts::PI.powi(3) * r_eff * r_eff))
                .cbrt();
            let area = std::f64::consts::PI * a * a;
            let p_mean = (2.0 / 3.0) * p0_w;
            let tau_max = 0.31 * p0_w;
            let z_tau = 0.48 * a;
            let delta = a * a / r_eff;
            let k_n = 2.0 * e_star * a;
            (
                "point", a, area, p0, p0_w, p_mean, tau_max, z_tau, delta, k_n,
            )
        };

        let yield_sf = if p0_wedge > 1e-12 {
            sy_t / p0_wedge
        } else {
            1e9
        };
        let brinell_sf = if p0_wedge > 1e-12 {
            1.6 * sy_t / p0_wedge
        } else {
            1e9
        };

        let mut persisted = Value::Null;
        if flag(&args, "persist_to_doc") {
            let d = self.doc.as_mut().ok_or(NO_DOC)?;
            let id = args
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("hertz_contact")
                .to_string();
            let contact = HertzContact {
                id,
                mat: target_mat_id.unwrap_or("part").to_string(),
                indenter: indenter_mat_id.unwrap_or("steel_10_9").to_string(),
                r: r_eff,
                hole_r,
                length: if hole_r.is_some() { None } else { explicit_len },
                force: force_n,
                wedge,
                case: args
                    .get("case")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            };
            let out = apply_doc_command(d, DocCommand::UpsertHertzContact { contact })?;
            persisted = json!({
                "id": out.entity_id,
                "action": out.action,
                "problems": out.problems,
            });
        }

        Ok(json!({
            "mode": mode,
            "target_material": target_mat.as_ref().map(|m| m.id.as_str()).unwrap_or("inline"),
            "indenter_material": indenter_mat.as_ref().map(|m| m.id.as_str()).unwrap_or("inline"),
            "e_star_mpa": e_star,
            "r_eff_mm": r_eff,
            "contact_length_mm": line_len,
            "force_n": force_n,
            "wedge": wedge,
            "f_wedge_n": f_wedge,
            "contact_half_width_or_radius_mm": half_w_or_a,
            "contact_area_mm2": contact_area,
            "p0_mpa": p0,
            "p0_wedge_mpa": p0_wedge,
            "p_mean_mpa": p_mean,
            "tau_max_mpa": tau_max,
            "z_tau_max_mm": z_tau_max,
            "indentation_mm": delta_mm,
            "normal_stiffness_n_per_mm": k_n_n_per_mm,
            "target_yield_mpa": sy_t,
            "yield_sf": yield_sf,
            "brinell_sf": brinell_sf,
            "brinells": p0_wedge > sy_t,
            "persisted": persisted,
        }))
    }

    /// Extract 3D FEA scalar surrogates (`fea_mass_g`, `fea_compliance`, `fea_max_disp_mm`,
    /// `fea_max_vm_mpa`, `fea_max_temp_c`, `fea_mode1_hz`) from the open `.fsm` document and
    /// inject them into `doc.lets` so declarative 0D/1D `system` equations can couple directly
    /// to live 3D continuum stiffness, mass, thermal, and modal responses.
    fn inject_3d_surrogate_lets(
        &mut self,
        metrics: &[String],
        dofs: Option<u64>,
        h: Option<f64>,
    ) -> Result<Value, String> {
        let want_modal = metrics
            .iter()
            .any(|m| matches!(m.as_str(), "mode_1_hz" | "fea_mode1_hz" | "mode_1" | "all"));
        let want_static = metrics.iter().any(|m| {
            matches!(
                m.as_str(),
                "mass_g"
                    | "fea_mass_g"
                    | "compliance"
                    | "fea_compliance"
                    | "max_displacement"
                    | "fea_max_disp_mm"
                    | "max_vm_elem"
                    | "fea_max_vm_mpa"
                    | "max_temp"
                    | "fea_max_temp_c"
                    | "all"
            )
        });
        let mut injected = serde_json::Map::new();
        let d_snap = self.doc()?.clone();
        if d_snap.root.is_empty() {
            return Err("extract_3d_lets: open document has no 3D shapes".into());
        }
        // Temporarily drop `system_block` while computing the 3D surrogate baseline so a not-yet-
        // validated system block referencing `fea_*` lets can be populated before compiling.
        let mut bare = d_snap.clone();
        bare.system_block = None;
        if bare.solve.build.is_none() {
            bare.solve.build = Some([0.0, 0.0]);
        }
        let bare_fsm = fsm::print(&bare);

        if want_static {
            let mut q = json!({ "kind": "solve" });
            if let Some(d_n) = dofs {
                q["dofs"] = json!(d_n);
            } else if let Some(hv) = h {
                q["h"] = json!(hv);
            } else {
                q["dofs"] = json!(6000);
            }
            let req = json!({ "apiv": APIV, "doc": bare_fsm, "question": q }).to_string();
            let ans = respond(&req);
            if ans.is_error {
                return Err(format!("extract_3d_lets static solve failed: {}", ans.body));
            }
            let v: Value = serde_json::from_str(&ans.body)
                .map_err(|e| format!("extract_3d_lets parse: {e}"))?;
            if let Some(mass_g) = v
                .pointer("/single/graded/mass_g")
                .or_else(|| v.pointer("/single/peel/mass_g"))
                .and_then(Value::as_f64)
            {
                injected.insert("fea_mass_g".into(), json!(mass_g));
            }
            if let Some(cases) = v.pointer("/single/cases").and_then(Value::as_array) {
                let max_disp = cases
                    .iter()
                    .filter_map(|c| c.get("max_displacement").and_then(Value::as_f64))
                    .fold(0.0f64, f64::max);
                let max_vm = cases
                    .iter()
                    .filter_map(|c| c.get("max_von_mises").and_then(Value::as_f64))
                    .fold(0.0f64, f64::max);
                let max_comp = cases
                    .iter()
                    .filter_map(|c| c.get("compliance").and_then(Value::as_f64))
                    .fold(0.0f64, f64::max);
                let max_t = cases
                    .iter()
                    .filter_map(|c| c.get("max_temp").and_then(Value::as_f64))
                    .fold(f64::NEG_INFINITY, f64::max);
                injected.insert("fea_max_disp_mm".into(), json!(max_disp));
                injected.insert("fea_max_vm_mpa".into(), json!(max_vm));
                injected.insert("fea_compliance".into(), json!(max_comp));
                if max_t.is_finite() {
                    injected.insert("fea_max_temp_c".into(), json!(max_t));
                }
            }
        }
        if want_modal {
            let mut q = json!({ "kind": "modes", "n": 3 });
            if let Some(d_n) = dofs {
                q["dofs"] = json!(d_n);
            } else if let Some(hv) = h {
                q["h"] = json!(hv);
            } else {
                q["dofs"] = json!(5000);
            }
            let req = json!({ "apiv": APIV, "doc": bare_fsm, "question": q }).to_string();
            let ans = respond(&req);
            if ans.is_error {
                return Err(format!("extract_3d_lets modal solve failed: {}", ans.body));
            }
            let v: Value = serde_json::from_str(&ans.body)
                .map_err(|e| format!("extract_3d_lets modal parse: {e}"))?;
            if let Some(f1) = v
                .pointer("/single/modes/frequencies_hz/0")
                .and_then(Value::as_f64)
            {
                injected.insert("fea_mode1_hz".into(), json!(f1));
            }
        }

        let d = self.doc.as_mut().ok_or(NO_DOC)?;
        for (k, val) in &injected {
            if let Some(num) = val.as_f64() {
                let _ = apply_doc_command(
                    d,
                    DocCommand::SetLet {
                        name: k.clone(),
                        value: num,
                        expr: None,
                    },
                )?;
            }
        }
        Ok(Value::Object(injected))
    }

    /// Author, update, or clear a declarative `system <id> { ... }` 0D/1D coupled equation block
    /// in the active `.fsm` document without hand-editing raw `.fsm` syntax. Supports optional
    /// `extract_3d_lets` 3D-FEA surrogate injection and optional immediate `solve_now: true`.
    fn upsert_system_block(&mut self, args: Value) -> Result<Value, String> {
        if self.doc.is_none() {
            self.doc = Some(Document::default());
        }
        if flag(&args, "clear") {
            let d = self.doc.as_mut().ok_or(NO_DOC)?;
            let out = apply_doc_command(d, DocCommand::SetSystemBlock { system: None })?;
            return Ok(json!({
                "cleared": true,
                "problems": out.problems,
            }));
        }

        let mut injected_lets = Value::Null;
        if let Some(ext) = args.get("extract_3d_lets") {
            let metrics: Vec<String> = if ext.as_bool() == Some(true) {
                vec!["all".to_string()]
            } else if let Some(arr) = ext.as_array() {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            } else {
                Vec::new()
            };
            if !metrics.is_empty() {
                injected_lets = self.inject_3d_surrogate_lets(
                    &metrics,
                    args.get("dofs").and_then(Value::as_u64),
                    args.get("h").and_then(Value::as_f64),
                )?;
            }
        }

        let solve_now = flag(&args, "solve_now");
        let sync_cad = args
            .get("sync_cad")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let raw_sys = args.get("system").cloned().unwrap_or(args);
        let normalized = normalize_declarative_system_json(raw_sys)?;
        let sys: DeclarativeSystem = serde_json::from_value(normalized)
            .map_err(|e| format!("upsert_system_block: invalid system schema: {e}"))?;
        let sys_id = sys.id.clone();

        let d = self.doc.as_mut().ok_or(NO_DOC)?;
        let out = apply_doc_command(d, DocCommand::SetSystemBlock { system: Some(sys) })?;
        let printed = fsm::print(d);
        let mut resp = json!({
            "system_id": sys_id,
            "action": out.action,
            "injected_3d_lets": injected_lets,
            "problems": out.problems,
            "fsm": printed,
        });
        if solve_now {
            let solved = self.solve_coupled_system(json!({
                "system_id": sys_id,
                "sync_cad": sync_cad,
            }))?;
            resp["solved"] = solved;
        }
        Ok(resp)
    }

    fn upsert_custom_material(&mut self, args: Value) -> Result<Value, String> {
        let id = text_field("id", &args)?;
        let e = number_field("e", &args)?;
        let nu = number_field("nu", &args)?;
        let yield_strength = args
            .get("yield_strength")
            .or_else(|| args.get("yield"))
            .and_then(Value::as_f64)
            .ok_or_else(|| "upsert_custom_material: missing yield_strength/yield".to_string())?;
        let density = number_field("density", &args)?;
        let min_wall = args
            .get("min_wall")
            .or_else(|| args.get("wall"))
            .and_then(Value::as_f64)
            .unwrap_or(0.8);
        let role = match args
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("structural")
        {
            "structural" | "solid" | "" => MaterialRole::Structural,
            "fluid" => MaterialRole::Fluid,
            other => {
                return Err(format!(
                    "upsert_custom_material: invalid role {other:?} (expected structural|fluid)"
                ))
            }
        };
        let mat = materials::Material {
            id: id.clone(),
            name: args
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(&id)
                .to_string(),
            e,
            nu,
            yield_strength,
            density,
            min_wall,
            alpha: args
                .get("alpha")
                .or_else(|| args.get("a"))
                .and_then(Value::as_f64),
            k: args.get("k").and_then(Value::as_f64),
            cp: args.get("cp").and_then(Value::as_f64),
            yield_z: args.get("yield_z").and_then(Value::as_f64),
            shear_z: args.get("shear_z").and_then(Value::as_f64),
            hardening_n: args.get("hardening_n").and_then(Value::as_f64),
            hardening_k: args.get("hardening_k").and_then(Value::as_f64),
            weibull_m: args.get("weibull_m").and_then(Value::as_f64),
            role,
            source: args
                .get("source")
                .and_then(Value::as_str)
                .unwrap_or("Custom user material")
                .to_string(),
        };
        let d = self.doc.as_mut().ok_or(NO_DOC)?;
        let out = apply_doc_command(d, DocCommand::UpsertCustomMaterial { material: mat })?;
        Ok(json!({ "id": id, "action": out.action, "problems": out.problems }))
    }

    /// Update an existing `let` variable (or dotted parameter address `<id>.<attr>[.<n>]`),
    /// or define a new `let` variable, and re-evaluate all dependent consumer expressions
    /// and bound parametric sketch features.
    fn set_let(&mut self, args: Value) -> Result<Value, String> {
        let name = text_field("name", &args).or_else(|_| text_field("addr", &args))?;
        let value = number_field("value", &args)?;
        let expr = args
            .get("expr")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let d = self.doc.as_mut().ok_or(NO_DOC)?;
        let is_dotted = name.contains('.');
        let out = apply_doc_command(
            d,
            DocCommand::SetLet {
                name: name.clone(),
                value,
                expr,
            },
        )?;
        if is_dotted {
            Ok(json!({"name": name, "value": value, "problems": out.problems}))
        } else {
            Ok(json!({"name": name, "value": value, "lets": d.lets, "problems": out.problems}))
        }
    }

    fn upsert_assert(&mut self, args: Value) -> Result<Value, String> {
        let index = args
            .get("index")
            .and_then(Value::as_u64)
            .map(|v| v as usize);
        let metric = text_field("metric", &args)?;
        let target = match args.get("target") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            _ => return Err("upsert_assert: 'target' is required (string or number)".into()),
        };
        let label = args
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let tolerance = args
            .get("tolerance")
            .or_else(|| args.get("tol"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let unit = args
            .get("unit")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let d = self.doc.as_mut().ok_or(NO_DOC)?;
        let out = apply_doc_command(
            d,
            DocCommand::UpsertAssert {
                index,
                assertion: fsm::LiterateAssert {
                    label,
                    metric,
                    target,
                    tolerance,
                    unit,
                },
            },
        )?;
        Ok(json!({
            "label": out.entity_id,
            "action": out.action,
            "asserts": d.asserts,
            "problems": out.problems,
        }))
    }

    fn delete_assert(&mut self, args: Value) -> Result<Value, String> {
        let d = self.doc.as_mut().ok_or(NO_DOC)?;
        let idx = if let Some(i) = args.get("index").and_then(Value::as_u64) {
            i as usize
        } else if let Some(lbl) = args.get("label").and_then(Value::as_str) {
            d.asserts
                .iter()
                .position(|a| a.label == lbl)
                .ok_or_else(|| format!("delete_assert: no assert with label {lbl:?}"))?
        } else {
            return Err("delete_assert: provide 'index' or 'label'".into());
        };
        let out = apply_doc_command(d, DocCommand::DeleteAssert { index: idx })?;
        Ok(json!({
            "label": out.entity_id,
            "action": out.action,
            "asserts": d.asserts,
            "problems": out.problems,
        }))
    }

    fn upsert_uncertainty(&mut self, args: Value) -> Result<Value, String> {
        let index = args
            .get("index")
            .and_then(Value::as_u64)
            .map(|v| v as usize);
        let param = text_field("param", &args)?;
        let std = args
            .get("std")
            .or_else(|| args.get("sigma"))
            .and_then(Value::as_f64);
        let cv = args.get("cv").and_then(Value::as_f64);
        let label = args
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let unit = args
            .get("unit")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let d = self.doc.as_mut().ok_or(NO_DOC)?;
        let out = apply_doc_command(
            d,
            DocCommand::UpsertUncertainty {
                index,
                uncertainty: UncertaintySpec {
                    label,
                    param,
                    std,
                    cv,
                    unit,
                },
            },
        )?;
        Ok(json!({
            "label": out.entity_id,
            "action": out.action,
            "uncertainties": d.uncertainties,
            "problems": out.problems,
        }))
    }

    fn delete_uncertainty(&mut self, args: Value) -> Result<Value, String> {
        let d = self.doc.as_mut().ok_or(NO_DOC)?;
        let idx = if let Some(i) = args.get("index").and_then(Value::as_u64) {
            i as usize
        } else if let Some(lbl) = args.get("label").and_then(Value::as_str) {
            d.uncertainties
                .iter()
                .position(|u| u.label == lbl)
                .ok_or_else(|| format!("delete_uncertainty: no uncertainty with label {lbl:?}"))?
        } else if let Some(prm) = args.get("param").and_then(Value::as_str) {
            d.uncertainties
                .iter()
                .position(|u| u.param == prm)
                .ok_or_else(|| format!("delete_uncertainty: no uncertainty on param {prm:?}"))?
        } else {
            return Err("delete_uncertainty: provide 'index', 'label', or 'param'".into());
        };
        let out = apply_doc_command(d, DocCommand::DeleteUncertainty { index: idx })?;
        Ok(json!({
            "label": out.entity_id,
            "action": out.action,
            "uncertainties": d.uncertainties,
            "problems": out.problems,
        }))
    }

    fn upsert_observe(&mut self, args: Value) -> Result<Value, String> {
        let index = args
            .get("index")
            .and_then(Value::as_u64)
            .map(|v| v as usize);
        let metric = text_field("metric", &args)?;
        let measured = args
            .get("measured")
            .or_else(|| args.get("value"))
            .and_then(Value::as_f64)
            .ok_or_else(|| "upsert_observe: missing numeric 'measured'".to_string())?;
        let std = args
            .get("std")
            .or_else(|| args.get("sigma"))
            .and_then(Value::as_f64)
            .ok_or_else(|| "upsert_observe: missing positive 'std'".to_string())?;
        let label = args
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let unit = args
            .get("unit")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let d = self.doc.as_mut().ok_or(NO_DOC)?;
        let out = apply_doc_command(
            d,
            DocCommand::UpsertObserve {
                index,
                observation: ObserveSpec {
                    label,
                    metric,
                    measured,
                    std,
                    unit,
                },
            },
        )?;
        Ok(json!({
            "label": out.entity_id,
            "action": out.action,
            "observations": d.observations,
            "problems": out.problems,
        }))
    }

    fn delete_observe(&mut self, args: Value) -> Result<Value, String> {
        let d = self.doc.as_mut().ok_or(NO_DOC)?;
        let idx = if let Some(i) = args.get("index").and_then(Value::as_u64) {
            i as usize
        } else if let Some(lbl) = args.get("label").and_then(Value::as_str) {
            d.observations
                .iter()
                .position(|o| o.label == lbl)
                .ok_or_else(|| format!("delete_observe: no observation with label {lbl:?}"))?
        } else if let Some(met) = args.get("metric").and_then(Value::as_str) {
            d.observations
                .iter()
                .position(|o| o.metric == met)
                .ok_or_else(|| format!("delete_observe: no observation on metric {met:?}"))?
        } else {
            return Err("delete_observe: provide 'index', 'label', or 'metric'".into());
        };
        let out = apply_doc_command(d, DocCommand::DeleteObserve { index: idx })?;
        Ok(json!({
            "label": out.entity_id,
            "action": out.action,
            "observations": d.observations,
            "problems": out.problems,
        }))
    }

    /// Configure or update the document's `fill` specification (TPMS family, mode, cell,
    /// skin, `skin_max`, density range, curve, min_wall, protected shapes, margin, case,
    /// or lattice rotation), or clear it when `"clear": true` is passed.
    fn set_fill(&mut self, args: Value) -> Result<Value, String> {
        let d = self.doc.as_mut().ok_or(NO_DOC)?;
        if flag(&args, "clear") {
            d.fill = None;
            let problems = d.validate();
            return Ok(json!({"fill": Value::Null, "problems": problems}));
        }
        let mut f = d.fill.clone().unwrap_or_default();
        if let Some(fam) = args
            .get("family")
            .or_else(|| args.get("kind"))
            .and_then(Value::as_str)
        {
            f.family = match fam {
                "gyroid" => Family::Gyroid,
                "primitive" | "schwarz_p" => Family::Primitive,
                "diamond" => Family::Diamond,
                other => return Err(format!("set_fill: unknown lattice family {other:?}")),
            };
        }
        if let Some(m) = args.get("morph") {
            if m.is_null() {
                f.morph = None;
            } else if let Some(s) = m.as_str() {
                f.morph = match s {
                    "" | "none" => None,
                    "gyroid" => Some(Family::Gyroid),
                    "primitive" | "schwarz_p" => Some(Family::Primitive),
                    "diamond" => Some(Family::Diamond),
                    other => {
                        return Err(format!("set_fill: unknown morph lattice family {other:?}"))
                    }
                };
            } else {
                return Err("set_fill: morph must be a lattice family string or null".into());
            }
        }
        if let Some(mode) = args.get("mode").and_then(Value::as_str) {
            f.mode = match mode {
                "sheet" => FillMode::Sheet,
                "network" => FillMode::Network,
                other => return Err(format!("set_fill: unknown fill mode {other:?}")),
            };
        }
        if let Some(v) = args
            .get("cell")
            .or_else(|| args.get("cell_mm"))
            .and_then(Value::as_f64)
        {
            f.cell = v;
        }
        if let Some(cm) = args.get("cell_min") {
            if cm.is_null() {
                f.cell_min = None;
            } else if let Some(v) = cm.as_f64() {
                f.cell_min = if (v - f.cell).abs() <= 1e-9 {
                    None
                } else {
                    Some(v)
                };
            } else {
                return Err("set_fill: cell_min must be a number or null".into());
            }
        }
        if let Some(v) = args.get("skin").and_then(Value::as_f64) {
            f.skin = v;
        }
        if let Some(sm) = args.get("skin_max") {
            if sm.is_null() {
                f.skin_max = None;
            } else if let Some(v) = sm.as_f64() {
                f.skin_max = if v <= f.skin { None } else { Some(v) };
            } else {
                return Err("set_fill: skin_max must be a number or null".into());
            }
        }
        if let Some(er) = args.get("erode") {
            if er.is_null() {
                f.erode = None;
            } else if let Some(v) = er.as_f64() {
                if !v.is_finite() || v < 0.0 {
                    return Err(format!("set_fill: erode must be non-negative (got {v})"));
                }
                f.erode = if v <= 1e-9 { None } else { Some(v) };
            } else {
                return Err("set_fill: erode must be a number or null".into());
            }
        }
        if let Some(v) = args
            .get("rho_min")
            .or_else(|| args.get("density_min"))
            .and_then(Value::as_f64)
        {
            f.rho_min = v;
        }
        if let Some(v) = args
            .get("rho_max")
            .or_else(|| args.get("density_max"))
            .and_then(Value::as_f64)
        {
            f.rho_max = v;
        }
        if let Some(v) = args.get("curve").and_then(Value::as_f64) {
            f.curve = v;
        }
        if let Some(v) = args.get("min_wall").and_then(Value::as_f64) {
            f.min_wall = v;
        }
        if let Some(v) = args.get("margin").and_then(Value::as_f64) {
            f.margin = v;
        }
        if let Some(p) = args.get("protect") {
            f.protect =
                serde_json::from_value(p.clone()).map_err(|e| format!("set_fill: protect: {e}"))?;
        }
        if let Some(c) = args.get("case") {
            f.case = if c.is_null() {
                None
            } else {
                Some(
                    c.as_str()
                        .ok_or_else(|| "set_fill: case must be a string or null".to_string())?
                        .to_string(),
                )
            };
        }
        if let Some(rot) = args.get("rotate") {
            f.rotate = serde_json::from_value(rot.clone())
                .map_err(|e| format!("set_fill: rotate: {e}"))?;
        }
        d.fill = Some(f);
        let problems = d.validate();
        Ok(json!({"fill": d.fill, "problems": problems}))
    }

    /// Configure, update, or clear (`clear: true`) the document's `hx` TPMS porous-media
    /// Darcy–Forchheimer & two-stream conjugate heat-exchanger specification via `DocCommand::SetHx`.
    fn set_hx(&mut self, args: Value) -> Result<Value, String> {
        let d = self.doc.as_mut().ok_or(NO_DOC)?;
        if flag(&args, "clear") {
            let out = apply_doc_command(d, DocCommand::SetHx { hx: None })?;
            return Ok(json!({"hx": Value::Null, "problems": out.problems}));
        }
        let mut h = d.hx.clone().unwrap_or(HxSpec {
            inlet: String::new(),
            outlet: String::new(),
            mdot: 0.05,
            tin: 80.0,
            fluid: HxFluid::Water,
            arrangement: HxArrangement::Counterflow,
            cold_mdot: None,
            cold_tin: 20.0,
            cold_fluid: None,
            pout_kpa: 100.0,
        });
        if let Some(s) = args.get("inlet").and_then(Value::as_str) {
            h.inlet = s.to_string();
        }
        if let Some(s) = args.get("outlet").and_then(Value::as_str) {
            h.outlet = s.to_string();
        }
        if h.inlet.trim().is_empty() || h.outlet.trim().is_empty() {
            return Err("set_hx: both 'inlet' and 'outlet' region ids are required".into());
        }
        if let Some(v) = args.get("mdot").and_then(Value::as_f64) {
            h.mdot = v;
        }
        if let Some(v) = args.get("tin").and_then(Value::as_f64) {
            h.tin = v;
        }
        if let Some(s) = args.get("fluid").and_then(Value::as_str) {
            h.fluid = HxFluid::parse(s).ok_or_else(|| {
                format!("set_hx: unknown fluid {s:?} (expected water|air|glycol50|he_2mpa)")
            })?;
        }
        if let Some(s) = args.get("arrangement").and_then(Value::as_str) {
            h.arrangement = HxArrangement::parse(s).ok_or_else(|| {
                format!("set_hx: unknown arrangement {s:?} (expected counterflow|parallel|crossflow|isothermal_wall)")
            })?;
        }
        if let Some(cm) = args.get("cold_mdot") {
            h.cold_mdot = if cm.is_null() {
                None
            } else {
                Some(
                    cm.as_f64()
                        .ok_or_else(|| "set_hx: cold_mdot must be a number or null".to_string())?,
                )
            };
        }
        if let Some(v) = args.get("cold_tin").and_then(Value::as_f64) {
            h.cold_tin = v;
        }
        if let Some(cf) = args.get("cold_fluid") {
            h.cold_fluid = if cf.is_null() {
                None
            } else {
                let s = cf
                    .as_str()
                    .ok_or_else(|| "set_hx: cold_fluid must be a string or null".to_string())?;
                if s.is_empty() || s == "same" {
                    None
                } else {
                    Some(HxFluid::parse(s).ok_or_else(|| {
                        format!("set_hx: unknown cold_fluid {s:?} (expected water|air|glycol50|he_2mpa)")
                    })?)
                }
            };
        }
        if let Some(v) = args
            .get("pout_kpa")
            .or_else(|| args.get("pout"))
            .and_then(Value::as_f64)
        {
            h.pout_kpa = v;
        }
        let out = apply_doc_command(d, DocCommand::SetHx { hx: Some(h) })?;
        Ok(json!({"hx": d.hx, "problems": out.problems}))
    }

    /// Set or clear the document's build orientation `solve build=(theta_deg, phi_deg)`
    /// (and optional `size`).
    fn set_build(&mut self, args: Value) -> Result<Value, String> {
        let d = self.doc.as_mut().ok_or(NO_DOC)?;
        if flag(&args, "clear") {
            d.solve.build = None;
        } else if let Some(ang) = args.get("angles") {
            let pair: [f64; 2] = serde_json::from_value(ang.clone())
                .map_err(|e| format!("set_build: angles: {e}"))?;
            d.solve.build = Some(pair);
        } else if args.get("theta").is_some() || args.get("phi").is_some() {
            let theta = number_field("theta", &args)?;
            let phi = number_field("phi", &args)?;
            d.solve.build = Some([theta, phi]);
        }
        if let Some(sz) = args.get("size") {
            d.solve.size = if sz.is_null() {
                None
            } else {
                Some(
                    sz.as_f64()
                        .ok_or_else(|| "set_build: size must be a number or null".to_string())?,
                )
            };
        }
        if let Some(pl) = args.get("plasticity") {
            d.solve.plasticity = if pl.is_null() {
                None
            } else {
                match pl.as_str().unwrap_or("") {
                    "" | "linear" | "none" => None,
                    "j2" => Some(PlasticityLaw::J2),
                    other => {
                        return Err(format!(
                            "set_build: unknown plasticity {other:?} (expected linear|j2)"
                        ))
                    }
                }
            };
        }
        if let Some(hn) = args.get("hardening_n") {
            d.solve.hardening_n =
                if hn.is_null() {
                    None
                } else {
                    Some(hn.as_f64().ok_or_else(|| {
                        "set_build: hardening_n must be a number or null".to_string()
                    })?)
                };
        }
        if let Some(tr) = args.get("t_ref").or_else(|| args.get("tref")) {
            d.solve.t_ref = if tr.is_null() {
                None
            } else {
                Some(
                    tr.as_f64()
                        .ok_or_else(|| "set_build: t_ref must be a number or null".to_string())?,
                )
            };
        }
        if let Some(te) = args.get("t_end") {
            d.solve.t_end = if te.is_null() {
                None
            } else {
                Some(
                    te.as_f64()
                        .ok_or_else(|| "set_build: t_end must be a number or null".to_string())?,
                )
            };
        }
        if let Some(st) = args.get("steps") {
            d.solve.steps = if st.is_null() {
                None
            } else {
                Some(st.as_u64().ok_or_else(|| {
                    "set_build: steps must be a positive integer or null".to_string()
                })? as usize)
            };
        }
        if let Some(ti) = args.get("t_init") {
            d.solve.t_init = if ti.is_null() {
                None
            } else {
                Some(
                    ti.as_f64()
                        .ok_or_else(|| "set_build: t_init must be a number or null".to_string())?,
                )
            };
        }
        let problems = d.validate();
        Ok(json!({"solve": d.solve, "problems": problems}))
    }

    fn doc_text(&mut self, _args: Value) -> Result<Value, String> {
        let d = self.doc()?;
        Ok(json!({"text": fsm::print(d)}))
    }

    /// The API question, unchanged: the tool arguments ARE a `QuestionSpec` (its serde
    /// shape, `kind`-tagged), so parsing the arguments with it is the same discipline the
    /// request parser applies. The session's document travels as `.fsm` text (a print of
    /// the current model, edits included), or as a rebuilt `.fsmz` when the document has
    /// mesh nodes and their grids are in this process — the form a worker job would carry.
    /// With mesh nodes but grids missing, the text form goes to [`respond`] anyway so the
    /// refusal is the engine's own contract sentence, identical to what a same-process
    /// API request gets.
    fn solve(&mut self, args: Value) -> Result<Value, String> {
        let mut spec_val = args;
        if spec_val.get("kind").is_none() {
            spec_val["kind"] = json!("solve");
        }
        let spec: QuestionSpec =
            serde_json::from_value(spec_val).map_err(|e| format!("solve: {e}"))?;
        let d = self.doc()?;
        let text = fsm::print(d);
        let has_mesh = has_mesh_nodes(d);
        let req = if has_mesh && missing_grids(d).is_empty() {
            let bytes = fsmz::save(d)?;
            json!({"apiv": APIV, "docz": b64::encode(&bytes), "question": spec})
        } else {
            json!({"apiv": APIV, "doc": text, "question": spec})
        };
        if let Some(ref rurl) = self.remote_compute_url {
            if let Ok((code, val, latency_ms)) =
                http::http_request_json(rurl, "POST", "/api/solve", Some(&req.to_string()), 60_000)
            {
                if code == 200 {
                    let mut out = val;
                    if let Some(obj) = out.as_object_mut() {
                        obj.insert("offloaded_to".to_string(), json!(rurl));
                        obj.insert("remote_roundtrip_ms".to_string(), json!(latency_ms));
                    }
                    return Ok(out);
                }
            }
        }
        let reply = respond(&req.to_string());
        // A processing error (the one-shot's exit 2) is a failed tool call; ok and
        // refusal envelopes are answers. The envelope travels as parsed JSON — the tool
        // result text must BE the envelope, not a quoted copy of it.
        if reply.is_error {
            Err(reply.body)
        } else {
            serde_json::from_str(&reply.body)
                .map_err(|e| format!("the engine envelope failed to re-parse: {e}"))
        }
    }

    fn verify(&mut self, args: Value) -> Result<Value, String> {
        let mut q = args;
        q["kind"] = json!("verify");
        self.solve(q)
    }

    fn transient_solve(&mut self, args: Value) -> Result<Value, String> {
        let mut q = args;
        q["kind"] = json!("transient");
        self.solve(q)
    }

    fn sensitivity(&mut self, args: Value) -> Result<Value, String> {
        let mut q = args;
        q["kind"] = json!("sensitivity");
        self.solve(q)
    }

    fn uq(&mut self, args: Value) -> Result<Value, String> {
        let mut q = args;
        q["kind"] = json!("uq");
        self.solve(q)
    }

    fn calibrate(&mut self, args: Value) -> Result<Value, String> {
        let apply = args.get("apply").and_then(Value::as_bool).unwrap_or(true);
        let mut q = args;
        if let Some(obj) = q.as_object_mut() {
            obj.remove("apply");
        }
        q["kind"] = json!("calibrate");
        let env = self.solve(q)?;
        if apply {
            if let Some(fsm_str) = env
                .pointer("/calibration/calibrated_fsm")
                .and_then(Value::as_str)
            {
                let d = fsm::parse(fsm_str).map_err(|e| e.to_string())?;
                self.doc = Some(d);
            }
        }
        Ok(env)
    }

    fn optimise(&mut self, args: Value) -> Result<Value, String> {
        let apply = args.get("apply").and_then(Value::as_bool).unwrap_or(true);
        let mut q = args;
        if let Some(obj) = q.as_object_mut() {
            obj.remove("apply");
        }
        q["kind"] = json!("optimise");
        let env = self.solve(q)?;
        if apply {
            if let Some(fsm_str) = env
                .pointer("/optimisation/optimised_fsm")
                .and_then(Value::as_str)
            {
                let d = fsm::parse(fsm_str).map_err(|e| e.to_string())?;
                self.doc = Some(d);
            }
        }
        Ok(env)
    }

    fn analyze_sdf_channel(&mut self, args: Value) -> Result<Value, String> {
        let mut spec: ChannelFlowSpec = serde_json::from_value(args.clone()).unwrap_or_default();
        if let Some(ax) = args.get("axis").and_then(Value::as_str) {
            spec.axis = ChannelAxis::parse(ax)?;
        }
        if let Some(pm) = args.get("passage_mode").and_then(Value::as_str) {
            spec.passage_mode = PassageMode::parse(pm)?;
        }
        let fixed_point = args
            .get("fixed_point")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let reg_arg = args
            .get("bind_region")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        if fixed_point {
            let d = self.doc()?;
            let region = reg_arg
                .clone()
                .or_else(|| d.channel.as_ref().map(|c| c.region.clone()))
                .ok_or_else(|| {
                    "analyze_sdf_channel with fixed_point=true requires bind_region (or a `channel` statement in the document)"
                        .to_string()
                })?;
            let thermal_case = args
                .get("thermal_case")
                .and_then(Value::as_str)
                .map(|s| s.to_string())
                .or_else(|| d.channel.as_ref().map(|c| c.thermal_case.clone()))
                .unwrap_or_else(|| "Channel Thermal".to_string());
            let pressure_case = args
                .get("pressure_case")
                .and_then(Value::as_str)
                .map(|s| s.to_string())
                .or_else(|| d.channel.as_ref().and_then(|c| c.pressure_case.clone()));
            let tol = args
                .get("tol_c")
                .or_else(|| args.get("tol"))
                .and_then(Value::as_f64)
                .unwrap_or(0.05);
            let max_iters = args
                .get("max_iters")
                .and_then(Value::as_u64)
                .map(|v| v as usize)
                .unwrap_or(12);
            let compliance_feedback = args
                .get("compliance_feedback")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let res = if let Some(h) = args.get("h").and_then(Value::as_f64) {
                fieldsmith_core::Resolution::Size(h)
            } else {
                let dofs = args
                    .get("dofs")
                    .and_then(Value::as_u64)
                    .map(|v| v as usize)
                    .unwrap_or(15_000);
                fieldsmith_core::Resolution::Dofs(dofs)
            };
            let ch_spec = fieldsmith_doc::ChannelCouplingSpec {
                region: region.clone(),
                axis: spec.axis.as_str().to_string(),
                mode: spec.passage_mode.as_str().to_string(),
                node_id: spec.node_id.clone(),
                stations: spec.stations,
                span: spec.span_mm,
                slice_h: spec.slice_h_mm,
                mdot: spec.mass_flow_kg_s,
                density: spec.density_kg_m3,
                viscosity: spec.viscosity_pa_s,
                conductivity: spec.conductivity_w_m_k,
                cp: spec.cp_j_kg_k,
                roughness: spec.roughness_mm,
                pin: spec.inlet_pressure_mpa,
                tin: spec.inlet_temp_c,
                twall: spec.wall_temp_c,
                thermal_case,
                pressure_case,
                fixed_point: true,
                tol,
                max_iters,
                compliance_feedback,
            };
            let persist_channel = args
                .get("persist_channel")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let (mut updated_doc, analysis) =
                fieldsmith_core::channel::solve_coupled_channel_3d_fixed_point(
                    d,
                    &ch_spec,
                    res,
                    question::clock,
                )
                .map_err(|e| e.0)?;
            if !persist_channel && d.channel.is_none() {
                updated_doc.channel = None;
            }
            let fp = analysis
                .channel
                .ok_or_else(|| "missing coupled channel result on analysis".to_string())?;
            let report = fp.profile.clone();
            self.doc = Some(updated_doc);
            return Ok(json!({
                "report": report,
                "bound_region": region,
                "fixed_point": fp,
            }));
        }

        let report = {
            let d = self.doc()?;
            run_sdf_channel(d, &spec)?
        };
        let mut bound_region: Option<String> = None;
        if let Some(reg) = reg_arg {
            let thermal_case = args
                .get("thermal_case")
                .and_then(Value::as_str)
                .unwrap_or("Channel Thermal");
            let pressure_case = args.get("pressure_case").and_then(Value::as_str);
            let d = self.doc.as_mut().ok_or(NO_DOC)?;
            bind_channel_bcs_to_region(d, &report, &reg, thermal_case, pressure_case)?;
            bound_region = Some(reg);
        }
        Ok(json!({
            "report": report,
            "bound_region": bound_region,
        }))
    }

    /// The export core: facts (including the display timings) and — when requested —
    /// the artifact bytes base64-encoded in a second text. No file is written; the
    /// client decides.
    fn export(&mut self, args: Value) -> Result<Value, String> {
        let d = self.doc()?;
        let h = match args.get("h") {
            Some(v) => v
                .as_f64()
                .ok_or_else(|| "export: h must be a number".to_string())?,
            None => 0.25,
        };
        if flag(&args, "slices") {
            let layer_h = match args.get("layer_h") {
                Some(v) => v
                    .as_f64()
                    .ok_or_else(|| "export: layer_h must be a number".to_string())?,
                None => 0.2,
            };
            let sopts = export::ExportSlicesOpts {
                h,
                layer_h,
                solid_only: flag(&args, "solid_only"),
                mf: flag(&args, "mf"),
            };
            let sx = export::export_slices(d, &sopts, question::clock)?;
            let mut facts = json!({
                "name": d.name,
                "slices": true,
                "h": sx.h,
                "layer_h": sx.layer_h,
                "layers": sx.layers,
                "polygons": sx.polygons,
                "open_chains": sx.open_chains,
                "stack_volume": sx.stack_volume,
                "field_volume": sx.reference.volume,
                "field_volume_error": sx.reference.error,
                "delta_percent": sx.delta_percent,
                "slice_ms": sx.slice_ms,
                "ref_ms": sx.ref_ms,
                "total_ms": sx.ms,
            });
            if let Some(g) = sx.graded {
                facts["graded"] =
                    json!({"mass_g": g.mass_g, "solid_mass_g": g.solid_mass_g, "ms": g.ms});
            }
            return if sx.mf.is_some() {
                Ok(json!({
                    "facts": facts,
                    "mf_b64": sx.mf.map(|b| b64::encode(&b)),
                }))
            } else {
                Ok(facts)
            };
        }
        let opts = export::ExportOpts {
            h,
            adaptive: flag(&args, "adaptive"),
            solid_only: flag(&args, "solid_only"),
            stl: flag(&args, "stl"),
            mf: flag(&args, "mf"),
        };
        let ex = export::export(d, &opts, question::clock)?;
        let mut facts = json!({
            "name": d.name,
            "h": ex.h,
            "adaptive": ex.adaptive,
            "verts": ex.verts,
            "tris": ex.tris,
            "mesh_volume": ex.mesh_volume,
            "field_volume": ex.reference.volume,
            "field_volume_error": ex.reference.error,
            "delta_percent": ex.delta_percent,
            "defects": {
                "open_edges": ex.defects.open_edges,
                "non_manifold_edges": ex.defects.non_manifold_edges,
                "orientation_defects": ex.defects.orientation_defects,
                "degenerate_triangles": ex.defects.degenerate_triangles,
                "self_intersections": ex.defects.self_intersections,
            },
            "mesh_ms": ex.mesh_ms,
            "ref_ms": ex.ref_ms,
            "scan_ms": ex.scan_ms,
            "total_ms": ex.ms,
        });
        if let Some(g) = ex.graded {
            facts["graded"] =
                json!({"mass_g": g.mass_g, "solid_mass_g": g.solid_mass_g, "ms": g.ms});
        }
        if !ex.parts.is_empty() {
            facts["volumes"] = json!(ex.parts.iter().map(|p| json!({
                "id": p.id, "material": p.material, "verts": p.verts, "tris": p.tris,
                "field_volume": p.volume.volume, "field_volume_error": p.volume.error, "ms": p.ms,
            })).collect::<Vec<_>>());
        }
        if ex.stl.is_some() || ex.mf.is_some() {
            Ok(json!({
                "facts": facts,
                "stl_b64": ex.stl.map(|b| b64::encode(&b)),
                "mf_b64": ex.mf.map(|b| b64::encode(&b)),
            }))
        } else {
            Ok(facts)
        }
    }

    /// Inspect the open document's full 3D CSG/SDF shape tree (`root`), `lets`, and `consumed` expressions.
    fn list_shapes(&mut self, _args: Value) -> Result<Value, String> {
        let d = self.doc()?;
        Ok(json!({
            "name": d.name,
            "material": d.material,
            "lets": d.lets,
            "consumed": d.consumed,
            "shapes": d.root,
        }))
    }

    /// Create or update a 3D CAD primitive shape (`box`, `cylinder`, `sphere`, `capsule`, `torus`)
    /// in the open document's root CSG/SDF tree.
    fn upsert_shape(&mut self, args: Value) -> Result<Value, String> {
        let d = self.doc.as_mut().ok_or(NO_DOC)?;
        let kind_str = text_field("kind", &args)?;
        let id = match args.get("id").and_then(Value::as_str) {
            Some(s) if !s.is_empty() => s.to_string(),
            _ => d.fresh_id(&kind_str),
        };
        if !fsm::is_ident(&id) {
            return Err(format!(
                "upsert_shape: {id:?} is not a valid shape identifier"
            ));
        }

        let op = match args.get("op").and_then(Value::as_str).unwrap_or("add") {
            "add" => Op::Add,
            "subtract" => Op::Subtract,
            "intersect" => Op::Intersect,
            other => {
                return Err(format!(
                    "upsert_shape: unknown op {other:?} (expected add|subtract|intersect)"
                ))
            }
        };
        let blend = args.get("blend").and_then(Value::as_f64).unwrap_or(0.0);
        let suppressed = flag(&args, "suppressed");
        let translate: [f64; 3] = match args.get("at") {
            Some(v) => {
                serde_json::from_value(v.clone()).map_err(|e| format!("upsert_shape: at: {e}"))?
            }
            None => [0.0, 0.0, 0.0],
        };
        let rotate: [f64; 3] = match args.get("rotate") {
            Some(v) => serde_json::from_value(v.clone())
                .map_err(|e| format!("upsert_shape: rotate: {e}"))?,
            None => [0.0, 0.0, 0.0],
        };
        let material = match args.get("material") {
            Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
            _ => None,
        };
        let color = match args.get("color") {
            Some(Value::String(s)) if !s.is_empty() => Some(
                canonical_color(s)
                    .ok_or_else(|| format!("upsert_shape: invalid hex color {s:?}"))?,
            ),
            _ => None,
        };
        let round = args.get("round").and_then(Value::as_f64).unwrap_or(0.0);

        let kind = match kind_str.as_str() {
            "box" => {
                let size: [f64; 3] = field("size", &args)?;
                NodeKind::Box { size, round }
            }
            "cylinder" => {
                let radius = number_field("radius", &args)?;
                let height = number_field("height", &args)?;
                NodeKind::Cylinder {
                    radius,
                    height,
                    round,
                }
            }
            "sphere" => {
                let radius = number_field("radius", &args)?;
                NodeKind::Sphere { radius }
            }
            "capsule" => {
                let radius = number_field("radius", &args)?;
                let length = number_field("length", &args)?;
                NodeKind::Capsule { radius, length }
            }
            "torus" => {
                let major = number_field("major", &args)?;
                let minor = number_field("minor", &args)?;
                NodeKind::Torus { major, minor }
            }
            "extrude" => {
                let height = number_field("height", &args)?;
                let profile = parse_profile_vertices(args.get("profile"))?;
                NodeKind::Extrude { profile, height }
            }
            "revolve" => {
                let angle = args.get("angle").and_then(Value::as_f64).unwrap_or(360.0);
                let profile = parse_profile_vertices(args.get("profile"))?;
                NodeKind::Revolve { profile, angle }
            }
            other => {
                return Err(format!(
                    "upsert_shape: unknown shape kind {other:?} (expected box|cylinder|sphere|capsule|torus|extrude|revolve)"
                ))
            }
        };

        let node = Node {
            id: id.clone(),
            op,
            blend,
            suppressed,
            transform: Transform { translate, rotate },
            material,
            color,
            kind,
        };

        let action = if let Some(slot) = d.root.iter().position(|n| n.id == id) {
            d.root[slot] = node;
            "updated"
        } else {
            d.root.push(node);
            "created"
        };
        let problems = d.validate();
        Ok(json!({
            "id": id,
            "action": action,
            "shapes": d.root.len(),
            "problems": problems,
        }))
    }

    /// Insert an engineering fixing (`self_tapping_screw`, `hex_head_screw`, `hex_cap_bolt`,
    /// `washer`, `hex_nut`, `nyloc_nut`, or `hook_clip_box`) from the built-in catalogue into
    /// the open document, automatically drilling/tapping/counterboring the fixed host object
    /// and computing the minimal (`T_min`) and maximal (`T_max`) torque envelope.
    fn insert_fixing(&mut self, args: Value) -> Result<Value, String> {
        let payload = args.get("request").cloned().unwrap_or(args);
        let request: FixingInsertRequest =
            serde_json::from_value(payload).map_err(|e| format!("insert_fixing: {e}"))?;
        if self.doc.is_none() {
            self.doc = Some(Document::default());
        }
        let d = self.doc.as_mut().ok_or(NO_DOC)?;
        let out = apply_doc_command(d, DocCommand::InsertFixing { request })?;
        Ok(json!({
            "fixing": out.fixing,
            "shapes": d.root.len(),
            "regions": d.regions.len(),
            "loads": d.loads.len(),
            "uncertainties": d.uncertainties.len(),
            "problems": out.problems,
        }))
    }

    /// Reconfigure an existing bolt or screw stack in-place (adding/removing an ISO 7089 washer,
    /// changing mated nut between `none`, `hex_nut`, and `nyloc_nut`, or changing fastener grade),
    /// updating 3D CSG geometry, `let` preload, and `LoadKind::Preload` simultaneously.
    fn reconfigure_fixing(&mut self, args: Value) -> Result<Value, String> {
        let payload = args.get("request").cloned().unwrap_or(args);
        let request: FixingReconfigureSpec =
            serde_json::from_value(payload).map_err(|e| format!("reconfigure_fixing: {e}"))?;
        let d = self.doc.as_mut().ok_or(NO_DOC)?;
        let out = apply_doc_command(d, DocCommand::ReconfigureFixing { request })?;
        Ok(json!({
            "fixing_stack": out.fixing_stack,
            "problems": out.problems,
        }))
    }

    /// Evaluate fastener / preloaded joint / snap-fit mechanics, VDI 2230 holdable forces,
    /// 4 open-standard benchmarks, and optional 2-parameter Weibull coupon regression via `QuestionSpec::Fixing`.
    fn evaluate_fixing(&mut self, args: Value) -> Result<Value, String> {
        let mut q = if args.get("input").is_some() {
            args
        } else {
            let samples = args.get("samples").cloned().unwrap_or_else(|| json!([]));
            let target_pf = args.get("target_pf").cloned();
            let mut input_obj = args;
            if let Some(map) = input_obj.as_object_mut() {
                map.remove("samples");
                map.remove("target_pf");
                map.remove("kind");
            }
            let mut base = json!({
                "input": input_obj,
                "samples": samples,
            });
            if let Some(pf) = target_pf {
                if !pf.is_null() {
                    base["target_pf"] = pf;
                }
            }
            base
        };
        if self.doc.is_none() {
            self.doc = Some(Document::default());
        }
        q["kind"] = json!("fixing");
        self.solve(q)
    }

    /// Stamp a parametric 3D S-Lock clinched joint onto a host sheet or standalone coupon,
    /// or dial in bottom coin thickness `X` (including `dial_optimal_x: true` -> `X*`),
    /// service loading angle `load_angle_deg`, `j2_plasticity`, and coin scatter UQ via `DocCommand::ApplyClinching`.
    fn apply_clinching(&mut self, args: Value) -> Result<Value, String> {
        let payload = args.get("request").cloned().unwrap_or(args);
        let request: ClinchingApplyRequest =
            serde_json::from_value(payload).map_err(|e| format!("apply_clinching: {e}"))?;
        if self.doc.is_none() {
            self.doc = Some(Document::default());
        }
        let d = self.doc.as_mut().ok_or(NO_DOC)?;
        let out = apply_doc_command(d, DocCommand::ApplyClinching { request })?;
        Ok(json!({
            "clinching": out.clinching,
            "shapes": d.root.len(),
            "loads": d.loads.len(),
            "uncertainties": d.uncertainties.len(),
            "problems": out.problems,
        }))
    }

    /// Evaluate sheet-metal clinching (Lee–Kim / Breda / Varis / Neuber–Hencky) forming force,
    /// neck/undercut closure, 51-point hat-curve process window, and optimal coin thickness `X*`
    /// via `QuestionSpec::Clinching`.
    fn evaluate_clinching(&mut self, mut args: Value) -> Result<Value, String> {
        if self.doc.is_none() {
            self.doc = Some(Document::default());
        }
        let mut q = if args.get("spec").is_some() {
            args
        } else {
            if let Some(map) = args.as_object_mut() {
                map.remove("kind");
            }
            let is_empty = args.as_object().is_none_or(|m| m.is_empty());
            if is_empty {
                json!({})
            } else {
                json!({ "spec": args })
            }
        };
        q["kind"] = json!("clinching");
        self.solve(q)
    }

    /// Solve a 2D parametric sketch (points, segments, circles, 12 geometric + 6 dimensional
    /// constraints, or declarative macros) using damped Levenberg–Marquardt + homotopy continuation
    /// and column-pivoted QR rank decomposition. Returns the solved `(x, y, bulge)` outer & hole
    /// loops, exact DOF count, per-point freedom status, and redundant/conflicting constraint IDs.
    fn solve_sketch(&mut self, args: Value) -> Result<Value, String> {
        let mut sk: ParametricSketch = if let Some(preset_name) =
            args.get("preset").and_then(Value::as_str)
        {
            let mut p = preset_sketch_template(preset_name)?;
            if let Some(sub) = args.get("sketch") {
                let extra: ParametricSketch = serde_json::from_value(sub.clone())
                    .map_err(|e| format!("solve_sketch: sketch: {e}"))?;
                for c in extra.constraints {
                    if let Some(ex) = p.constraints.iter_mut().find(|ec| ec.id == c.id) {
                        *ex = c;
                    } else {
                        p.constraints.push(c);
                    }
                }
            }
            p
        } else if let Some(sub) = args.get("sketch") {
            serde_json::from_value(sub.clone()).map_err(|e| format!("solve_sketch: sketch: {e}"))?
        } else {
            serde_json::from_value(args.clone()).map_err(|e| format!("solve_sketch: {e}"))?
        };

        let mut lets: Vec<(String, f64)> = self
            .doc
            .as_ref()
            .map(|d| d.lets.iter().map(|l| (l.name.clone(), l.value)).collect())
            .unwrap_or_default();
        if let Some(lets_obj) = args.get("lets").and_then(Value::as_object) {
            for (k, v) in lets_obj {
                if let Some(num) = v.as_f64() {
                    if let Some(ex) = lets.iter_mut().find(|(n, _)| n == k) {
                        ex.1 = num;
                    } else {
                        lets.push((k.clone(), num));
                    }
                }
            }
        }

        let report = solve_sketch_doc(&mut sk, &lets)?;
        serde_json::to_value(report).map_err(|e| e.to_string())
    }

    /// Persist and solve a named 2D parametric sketch in `doc.sketches` (creating or updating by `id`)
    /// and re-synchronize any 3D `sketchfeature` bindings referencing that sketch.
    fn upsert_sketch(&mut self, args: Value) -> Result<Value, String> {
        let sketch: ParametricSketch = if let Some(sub) = args.get("sketch") {
            serde_json::from_value(sub.clone())
                .map_err(|e| format!("upsert_sketch: sketch: {e}"))?
        } else {
            serde_json::from_value(args).map_err(|e| format!("upsert_sketch: {e}"))?
        };
        if self.doc.is_none() {
            self.doc = Some(Document::default());
        }
        let d = self.doc.as_mut().ok_or(NO_DOC)?;
        let outcome = apply_doc_command(d, DocCommand::UpsertSketch { sketch })?;
        Ok(json!({
            "id": outcome.entity_id,
            "action": outcome.action,
            "report": outcome.sketch_report,
            "sketches": d.sketches.len(),
            "problems": outcome.problems,
        }))
    }

    /// Execute any typed [`DocCommand`] mutation against the open document using the shared
    /// authoritative reducer (`fieldsmith_doc::command::apply_doc_command`).
    fn exec_doc_command(&mut self, args: Value) -> Result<Value, String> {
        let cmd: DocCommand = if let Some(sub) = args.get("command") {
            serde_json::from_value(sub.clone()).map_err(|e| format!("apply_doc_command: {e}"))?
        } else {
            serde_json::from_value(args).map_err(|e| format!("apply_doc_command: {e}"))?
        };
        if self.doc.is_none() {
            self.doc = Some(Document::default());
        }
        let d = self.doc.as_mut().ok_or(NO_DOC)?;
        let outcome = apply_doc_command(d, cmd)?;
        serde_json::to_value(outcome).map_err(|e| e.to_string())
    }

    /// Solve a 2D parametric sketch on a datum plane (`"xy"`, `"xz"`, `"yz"`) or attached directly
    /// to a 3D shape face (`on: "<shape_id>.<face>"`) and compile it into a 3D feature
    /// (`boss_extrude`, `pocket_cut`, `revolve_boss`, or `revolve_cut`) in the open `.fsm` document.
    fn apply_sketch_feature(&mut self, args: Value) -> Result<Value, String> {
        let request: SketchFeatureRequest =
            serde_json::from_value(args).map_err(|e| format!("apply_sketch_feature: {e}"))?;
        if self.doc.is_none() {
            self.doc = Some(Document::default());
        }
        let d = self.doc.as_mut().ok_or(NO_DOC)?;
        let outcome = apply_doc_command(d, DocCommand::ApplySketchFeature { request })?;
        Ok(json!({
            "feature": outcome.sketch_feature,
            "shapes": d.root.len(),
            "sketches": d.sketches.len(),
            "sketch_features": d.sketch_features.len(),
            "problems": outcome.problems,
            "fsm": fsm::print(d),
        }))
    }

    /// Delete a shape, sketch, region, support, load, temperature, convection, or heatflux by `id`.
    fn delete_entity(&mut self, args: Value) -> Result<Value, String> {
        let id = text_field("id", &args)?;
        let d = self.doc.as_mut().ok_or(NO_DOC)?;
        let outcome = apply_doc_command(d, DocCommand::DeleteEntity { id })?;
        Ok(json!({
            "deleted": outcome.entity_id,
            "kind": outcome.entity_kind,
            "problems": outcome.problems,
        }))
    }

    /// List all registered pluggable [`CoupledEngineeringSystem`] domain packs, their design levers,
    /// epistemic uncertainties, engineering objectives, and reference scenarios.
    fn list_coupled_systems(&mut self, _args: Value) -> Result<Value, String> {
        let case = CffCase::uk5_reference()?;
        let bath_sys = FloatBathCoaterDesignSystem::new(case, 10);
        let nozzle_sys = RegenerativeCooledNozzleSystem::default();
        let candle_sys = SolarCandleIgnitionSystem;

        let bath_scenarios = vec![
            NamedScenario {
                name: "A. Baseline High-H₂ (115 mm sill, 10% H₂)".to_string(),
                description: "Conventional open front sill with high 10% H₂ atmosphere to suppress SnOₓ".to_string(),
                design_p: vec![115.0, 24.0, 48.0, 10.0, 210.0, -4.0],
            },
            NamedScenario {
                name: "B. Naive Low-H₂ (115 mm sill, 3.8% H₂)".to_string(),
                description: "Cuts H₂ to 3.8% without hydrodynamic sill barrier — triggers SnO₂ bloom & optical waves".to_string(),
                design_p: vec![115.0, 24.0, 48.0, 3.8, 210.0, -4.0],
            },
            NamedScenario {
                name: "C. Adjoint-Synthesised Sill + Coater (65 mm sill, 4.2% H₂)".to_string(),
                description: "65 mm sill + 28.5 m coater position + 260 A Lorentz damping + +1.5° cant satisfies all p90 gates at 58% lower H₂".to_string(),
                design_p: vec![65.0, 28.5, 34.0, 4.2, 260.0, 1.5],
            },
        ];

        let nozzle_scenarios = vec![
            NamedScenario {
                name: "A. Baseline Uncoated Liner (30 μm TBC, 0.42 kg/s H₂)".to_string(),
                description: "Thin 30 μm TBC with 2.4 mm channels — violates copper liner T_wall and compressive yield limits".to_string(),
                design_p: vec![2.4, 1.2, 30.0, 0.42],
            },
            NamedScenario {
                name: "B. Brute-Force High Coolant Flow (30 μm TBC, 0.72 kg/s H₂)".to_string(),
                description: "Pumps 0.72 kg/s H₂ through narrow channels — cools wall but wastes H₂ and spikes Δp".to_string(),
                design_p: vec![1.6, 1.2, 30.0, 0.72],
            },
            NamedScenario {
                name: "C. Graded TBC + High-Velocity Throat (145 μm TBC, 0.38 kg/s H₂)".to_string(),
                description: "Tailored 1.55 mm throat channel + 145 μm TBC reduces wall temperature and H₂ mass flow simultaneously".to_string(),
                design_p: vec![1.55, 0.95, 145.0, 0.38],
            },
        ];

        let candle_scenarios = candle_sys.named_scenarios();
        let fixing_sys = FastenerFixingSystem::new();
        let fixing_scenarios = vec![
            NamedScenario {
                name: "A. Plastic Boss Setting (M4 Self-Tapping in PETG, 1.45 N·m)".to_string(),
                description: "M4 Plastite self-tapping screw in ⌀10 mm PETG boss (E = 1.65 GPa, 12 g vibe) — governed by viscoplastic creep & boss hoop stress".to_string(),
                design_p: vec![1.45, 4.0, 0.70, 8.0, 10.0, 1.65, 12.0, -20.0],
            },
            NamedScenario {
                name: "B. Metal Housing Setting (M4 in AlSi10Mg LPBF, 3.20 N·m)".to_string(),
                description: "M4 screw in AlSi10Mg housing (E = 70 GPa, 18 g vibe) — higher T_max governed by thread shear & core tension-torsion yield".to_string(),
                design_p: vec![3.20, 4.0, 0.70, 8.0, 12.0, 70.0, 18.0, -40.0],
            },
            NamedScenario {
                name: "C. JWST Cryo-Optics Setting (M5 Ti64 in SiC Bench @ 38 K, 28 g Launch)".to_string(),
                description: "JWST-class M5 Ti-6Al-4V fastener on SiC optical bench (E = 410 GPa, ΔT = −255 °C cryo cooldown, 28 g Ariane 5 launch)".to_string(),
                design_p: vec![4.80, 5.0, 0.80, 12.0, 15.0, 410.0, 28.0, -255.0],
            },
        ];

        let drone_sys = DeadCatGeminiAntennaSystem::new();
        let drone_scenarios = vec![
            NamedScenario {
                name: "A. Unoptimised Tucked Pod (6.5 mm CFRP Standoff, Free-Space Lengths, 38° Skew)".to_string(),
                description: "Gemini V-antenna tucked flush against rear CFRP standoffs (d_cfrp = 6.5 mm, z = 4 mm) inside a thick 3.2 mm TPU boot — severe dielectric detuning, 42% CFRP eddy loss, and -14 dBi nose-on shadow null".to_string(),
                design_p: vec![6.5, 156.0, 59.0, 38.0, 4.0, 3.2, 0.0, 0.0],
            },
            NamedScenario {
                name: "B. Optimised Rear V-Tail Pod (24 mm Standoff, 88° Orthogonal Skew, L/C Matched)".to_string(),
                description: "Dielectric pre-compensated dipole lengths (136.5 / 51.2 mm) on a 24 mm elevated TPU boom (z = 16 mm, α = 88°) with L-network match — S11 < -18 dB in both bands and > 82% efficiency".to_string(),
                design_p: vec![24.0, 136.5, 51.2, 88.0, 16.0, 1.6, 1.8, 0.65],
            },
        ];

        let swirl_sys = AnnularSwirlSprayCombustorSystem::default();
        let swirl_scenarios = swirl_sys.named_scenarios();

        let mut systems = Vec::with_capacity(7);
        if let Some(ref doc) = self.doc {
            if doc.system_block.is_some() {
                let decl_sys = DeclarativeCoupledSystem::from_document(doc)?;
                systems.push(json!({
                    "system_id": decl_sys.system_id(),
                    "system_title": decl_sys.system_title(),
                    "industry_sector": decl_sys.industry_sector(),
                    "num_dofs": decl_sys.num_dofs(),
                    "fields": decl_sys.field_descriptors(),
                    "design_parameters": decl_sys.design_parameters(),
                    "epistemic_parameters": decl_sys.epistemic_parameters(),
                    "objectives": decl_sys.objective_descriptors(),
                    "scenarios": decl_sys.named_scenarios(),
                    "is_declarative_doc_system": true,
                }));
            }
        }
        systems.extend([
            json!({
                "system_id": bath_sys.system_id(),
                "system_title": bath_sys.system_title(),
                "industry_sector": bath_sys.industry_sector(),
                "num_dofs": bath_sys.num_dofs(),
                "fields": bath_sys.field_descriptors(),
                "design_parameters": bath_sys.design_parameters(),
                "epistemic_parameters": bath_sys.epistemic_parameters(),
                "objectives": bath_sys.objective_descriptors(),
                "scenarios": bath_scenarios,
            }),
            json!({
                "system_id": nozzle_sys.system_id(),
                "system_title": nozzle_sys.system_title(),
                "industry_sector": nozzle_sys.industry_sector(),
                "num_dofs": nozzle_sys.num_dofs(),
                "fields": nozzle_sys.field_descriptors(),
                "design_parameters": nozzle_sys.design_parameters(),
                "epistemic_parameters": nozzle_sys.epistemic_parameters(),
                "objectives": nozzle_sys.objective_descriptors(),
                "scenarios": nozzle_scenarios,
            }),
            json!({
                "system_id": candle_sys.system_id(),
                "system_title": candle_sys.system_title(),
                "industry_sector": candle_sys.industry_sector(),
                "num_dofs": candle_sys.num_dofs(),
                "fields": candle_sys.field_descriptors(),
                "design_parameters": candle_sys.design_parameters(),
                "epistemic_parameters": candle_sys.epistemic_parameters(),
                "objectives": candle_sys.objective_descriptors(),
                "scenarios": candle_scenarios,
            }),
            json!({
                "system_id": fixing_sys.system_id(),
                "system_title": fixing_sys.system_title(),
                "industry_sector": fixing_sys.industry_sector(),
                "num_dofs": fixing_sys.num_dofs(),
                "fields": fixing_sys.field_descriptors(),
                "design_parameters": fixing_sys.design_parameters(),
                "epistemic_parameters": fixing_sys.epistemic_parameters(),
                "objectives": fixing_sys.objective_descriptors(),
                "scenarios": fixing_scenarios,
            }),
            json!({
                "system_id": drone_sys.system_id(),
                "system_title": drone_sys.system_title(),
                "industry_sector": drone_sys.industry_sector(),
                "num_dofs": drone_sys.num_dofs(),
                "fields": drone_sys.field_descriptors(),
                "design_parameters": drone_sys.design_parameters(),
                "epistemic_parameters": drone_sys.epistemic_parameters(),
                "objectives": drone_sys.objective_descriptors(),
                "scenarios": drone_scenarios,
            }),
            json!({
                "system_id": swirl_sys.system_id(),
                "system_title": swirl_sys.system_title(),
                "industry_sector": swirl_sys.industry_sector(),
                "num_dofs": swirl_sys.num_dofs(),
                "fields": swirl_sys.field_descriptors(),
                "design_parameters": swirl_sys.design_parameters(),
                "epistemic_parameters": swirl_sys.epistemic_parameters(),
                "objectives": swirl_sys.objective_descriptors(),
                "scenarios": swirl_scenarios,
            }),
        ]);

        Ok(json!({ "systems": systems }))
    }

    /// Solve a registered [`CoupledEngineeringSystem`] at `design_p` and `epistemic_theta`,
    /// returning the converged monolithic state, Sparse Adjoint sensitivities `dΦ_m/dp_k`,
    /// `p10/p50/p90` epistemic intervals, and 3D `.fsm` CAD twin (automatically loaded into
    /// the open session document unless `sync_cad: false` is passed).
    fn solve_coupled_system(&mut self, args: Value) -> Result<Value, String> {
        let doc_decl_id = self
            .doc
            .as_ref()
            .and_then(|d| d.system_block.as_ref().map(|s| s.id.clone()));
        let doc_coupled_id = self.doc.as_ref().and_then(|d| d.coupled_system.clone());
        let system_id = args
            .get("system_id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| doc_decl_id.clone())
            .or(doc_coupled_id)
            .or_else(|| self.coupled_system_id.clone())
            .unwrap_or_else(|| "pilkington_float_bath_cvd_coater_v1".to_string());
        let sync_cad = args
            .get("sync_cad")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let req_p: Option<Vec<f64>> = args
            .get("design_p")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .or_else(|| self.design_p.clone());
        let req_theta: Option<Vec<f64>> = args
            .get("epistemic_theta")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .or_else(|| self.epistemic_theta.clone());

        if doc_decl_id.as_deref() == Some(system_id.as_str()) {
            let mut injected_lets = Value::Null;
            if let Some(ext) = args.get("extract_3d_lets") {
                let metrics: Vec<String> = if ext.as_bool() == Some(true) {
                    vec!["all".to_string()]
                } else if let Some(arr) = ext.as_array() {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                } else {
                    Vec::new()
                };
                if !metrics.is_empty() {
                    injected_lets = self.inject_3d_surrogate_lets(
                        &metrics,
                        args.get("dofs").and_then(Value::as_u64),
                        args.get("h").and_then(Value::as_f64),
                    )?;
                }
            }
            let doc_ref = self.doc.as_ref().expect("checked doc_decl_id");
            let sys = DeclarativeCoupledSystem::from_document(doc_ref)?;
            let explicit_p: Option<Vec<f64>> = args
                .get("design_p")
                .and_then(|v| serde_json::from_value(v.clone()).ok());
            let explicit_theta: Option<Vec<f64>> = args
                .get("epistemic_theta")
                .and_then(|v| serde_json::from_value(v.clone()).ok());
            let p = explicit_p
                .filter(|v| v.len() == sys.design_parameters().len())
                .unwrap_or_else(|| sys.nominal_design_vector());
            let theta = explicit_theta
                .filter(|v| v.len() == sys.epistemic_parameters().len())
                .unwrap_or_else(|| sys.nominal_epistemic_vector());
            let cfg = sys.engine_config();
            let analysis = MonolithicSystemEngine::solve_and_analyze(&sys, &cfg, &p, &theta)?;
            let obj_descs = sys.objective_descriptors();
            let pass_p50 = analysis.all_constraints_satisfied_p50(&obj_descs);
            let pass_p90 = analysis.all_constraints_satisfied_robust_p90(&obj_descs);
            let declarative_visual = sys.extract_visual_fields(&analysis.state, &p, &theta);
            let synced_doc = sys.synced_document(&analysis.state, &p, &theta)?;
            let fsm_3d = fsm::print(&synced_doc);
            if sync_cad {
                self.doc = Some(synced_doc);
            }
            self.coupled_system_id = Some(system_id);
            self.design_p = Some(p);
            self.epistemic_theta = Some(theta);
            return Ok(json!({
                "analysis": analysis,
                "constraints_pass_p50": pass_p50,
                "constraints_pass_robust_p90": pass_p90,
                "declarative_visual": declarative_visual,
                "injected_3d_lets": injected_lets,
                "synced_to_cad_doc": sync_cad,
                "fsm_3d": fsm_3d,
            }));
        }

        if system_id == "pilkington_float_bath_cvd_coater_v1" {
            let case = CffCase::uk5_reference()?;
            let sys = FloatBathCoaterDesignSystem::new(case, 10);
            let p = req_p
                .filter(|v| v.len() == sys.design_parameters().len())
                .unwrap_or_else(|| sys.nominal_design_vector());
            let theta = req_theta
                .filter(|v| v.len() == sys.epistemic_parameters().len())
                .unwrap_or_else(|| sys.nominal_epistemic_vector());
            let cfg = EngineConfig {
                dt_s: 3.0,
                num_bdf_steps: 1,
                max_newton_iters: 5,
                newton_tol: 1e-8,
                state_fd_eps: 1e-6,
            };
            let analysis = MonolithicSystemEngine::solve_and_analyze(&sys, &cfg, &p, &theta)?;
            let obj_descs = sys.objective_descriptors();
            let pass_p50 = analysis.all_constraints_satisfied_p50(&obj_descs);
            let pass_p90 = analysis.all_constraints_satisfied_robust_p90(&obj_descs);
            let fsm_3d = sys.build_3d_fsm_from_state(&analysis.state, &p, &theta);
            if sync_cad {
                if let Some(ref text) = fsm_3d {
                    let d = fsm::parse(text).map_err(|e| e.to_string())?;
                    self.doc = Some(d);
                }
            }
            self.coupled_system_id = Some(system_id);
            self.design_p = Some(p);
            self.epistemic_theta = Some(theta);
            Ok(json!({
                "analysis": analysis,
                "constraints_pass_p50": pass_p50,
                "constraints_pass_robust_p90": pass_p90,
                "synced_to_cad_doc": sync_cad && fsm_3d.is_some(),
                "fsm_3d": fsm_3d,
            }))
        } else if system_id == "regen_nozzle_h2_v1" {
            let sys = RegenerativeCooledNozzleSystem::default();
            let p = req_p
                .filter(|v| v.len() == sys.design_parameters().len())
                .unwrap_or_else(|| sys.nominal_design_vector());
            let theta = req_theta
                .filter(|v| v.len() == sys.epistemic_parameters().len())
                .unwrap_or_else(|| sys.nominal_epistemic_vector());
            let cfg = EngineConfig::default();
            let analysis = MonolithicSystemEngine::solve_and_analyze(&sys, &cfg, &p, &theta)?;
            let obj_descs = sys.objective_descriptors();
            let pass_p50 = analysis.all_constraints_satisfied_p50(&obj_descs);
            let pass_p90 = analysis.all_constraints_satisfied_robust_p90(&obj_descs);
            let fsm_3d = sys.build_3d_fsm_from_state(&analysis.state, &p, &theta);
            if sync_cad {
                if let Some(ref text) = fsm_3d {
                    let d = fsm::parse(text).map_err(|e| e.to_string())?;
                    self.doc = Some(d);
                }
            }
            self.coupled_system_id = Some(system_id);
            self.design_p = Some(p);
            self.epistemic_theta = Some(theta);
            Ok(json!({
                "analysis": analysis,
                "constraints_pass_p50": pass_p50,
                "constraints_pass_robust_p90": pass_p90,
                "synced_to_cad_doc": sync_cad && fsm_3d.is_some(),
                "fsm_3d": fsm_3d,
            }))
        } else if system_id == "solar_candle_ignition_v1" {
            let sys = SolarCandleIgnitionSystem;
            let p = req_p
                .filter(|v| v.len() == sys.design_parameters().len())
                .unwrap_or_else(|| sys.nominal_design_vector());
            let theta = req_theta
                .filter(|v| v.len() == sys.epistemic_parameters().len())
                .unwrap_or_else(|| sys.nominal_epistemic_vector());
            let cfg = EngineConfig::default();
            let analysis = MonolithicSystemEngine::solve_and_analyze(&sys, &cfg, &p, &theta)?;
            let obj_descs = sys.objective_descriptors();
            let pass_p50 = analysis.all_constraints_satisfied_p50(&obj_descs);
            let pass_p90 = analysis.all_constraints_satisfied_robust_p90(&obj_descs);
            let candle_flame_visual = sys.extract_visual_fields(&analysis.state, &p, &theta);
            let fsm_3d = sys.build_3d_fsm_from_state(&analysis.state, &p, &theta);
            if sync_cad {
                if let Some(ref text) = fsm_3d {
                    let d = fsm::parse(text).map_err(|e| e.to_string())?;
                    self.doc = Some(d);
                }
            }
            self.coupled_system_id = Some(system_id);
            self.design_p = Some(p);
            self.epistemic_theta = Some(theta);
            Ok(json!({
                "analysis": analysis,
                "constraints_pass_p50": pass_p50,
                "constraints_pass_robust_p90": pass_p90,
                "candle_flame_visual": candle_flame_visual,
                "synced_to_cad_doc": sync_cad && fsm_3d.is_some(),
                "fsm_3d": fsm_3d,
            }))
        } else if system_id == "jwst_fastener_fixing_envelope_v1" {
            let sys = FastenerFixingSystem::new();
            let p = req_p
                .filter(|v| v.len() == sys.design_parameters().len())
                .unwrap_or_else(|| sys.nominal_design_vector());
            let theta = req_theta
                .filter(|v| v.len() == sys.epistemic_parameters().len())
                .unwrap_or_else(|| sys.nominal_epistemic_vector());
            let cfg = EngineConfig::default();
            let analysis = MonolithicSystemEngine::solve_and_analyze(&sys, &cfg, &p, &theta)?;
            let obj_descs = sys.objective_descriptors();
            let pass_p50 = analysis.all_constraints_satisfied_p50(&obj_descs);
            let pass_p90 = analysis.all_constraints_satisfied_robust_p90(&obj_descs);
            let fsm_3d = sys.build_3d_fsm_from_state(&analysis.state, &p, &theta);
            if sync_cad {
                if let Some(ref text) = fsm_3d {
                    let d = fsm::parse(text).map_err(|e| e.to_string())?;
                    self.doc = Some(d);
                }
            }
            self.coupled_system_id = Some(system_id);
            self.design_p = Some(p);
            self.epistemic_theta = Some(theta);
            Ok(json!({
                "analysis": analysis,
                "constraints_pass_p50": pass_p50,
                "constraints_pass_robust_p90": pass_p90,
                "synced_to_cad_doc": sync_cad && fsm_3d.is_some(),
                "fsm_3d": fsm_3d,
            }))
        } else if system_id == "deadcat_4in_gemini_antenna_v1" {
            let sys = DeadCatGeminiAntennaSystem::new();
            let p = req_p
                .filter(|v| v.len() == sys.design_parameters().len())
                .unwrap_or_else(|| sys.nominal_design_vector());
            let theta = req_theta
                .filter(|v| v.len() == sys.epistemic_parameters().len())
                .unwrap_or_else(|| sys.nominal_epistemic_vector());
            let cfg = EngineConfig::default();
            let analysis = MonolithicSystemEngine::solve_and_analyze(&sys, &cfg, &p, &theta)?;
            let obj_descs = sys.objective_descriptors();
            let pass_p50 = analysis.all_constraints_satisfied_p50(&obj_descs);
            let pass_p90 = analysis.all_constraints_satisfied_robust_p90(&obj_descs);
            let spec = sys.spec_from_params(&p, &theta);
            let vna_report = analyze_drone_antenna(&spec);
            let fsm_3d = sys.build_3d_fsm(&p);
            if sync_cad {
                if let Some(ref text) = fsm_3d {
                    let d = fsm::parse(text).map_err(|e| e.to_string())?;
                    self.doc = Some(d);
                }
            }
            self.coupled_system_id = Some(system_id);
            self.design_p = Some(p);
            self.epistemic_theta = Some(theta);
            Ok(json!({
                "analysis": analysis,
                "constraints_pass_p50": pass_p50,
                "constraints_pass_robust_p90": pass_p90,
                "drone_antenna_vna": vna_report,
                "synced_to_cad_doc": sync_cad && fsm_3d.is_some(),
                "fsm_3d": fsm_3d,
            }))
        } else if system_id == "annular_swirl_spray_combustor_v1" {
            use fieldsmith_solve::coupled_system::{
                solve_annular_swirl_spray_combustor, SwirlSprayCombustorParams,
            };
            let sys = AnnularSwirlSprayCombustorSystem::default();
            let p = req_p
                .filter(|v| v.len() == sys.design_parameters().len())
                .unwrap_or_else(|| sys.nominal_design_vector());
            let theta = req_theta
                .filter(|v| v.len() == sys.epistemic_parameters().len())
                .unwrap_or_else(|| sys.nominal_epistemic_vector());
            let cfg = EngineConfig::default();
            let analysis = MonolithicSystemEngine::solve_and_analyze(&sys, &cfg, &p, &theta)?;
            let obj_descs = sys.objective_descriptors();
            let pass_p50 = analysis.all_constraints_satisfied_p50(&obj_descs);
            let pass_p90 = analysis.all_constraints_satisfied_robust_p90(&obj_descs);
            let swirl_report = solve_annular_swirl_spray_combustor(
                &SwirlSprayCombustorParams::from_vectors(&p, &theta),
            );
            let fsm_3d = sys.build_3d_fsm_from_state(&analysis.state, &p, &theta);
            if sync_cad {
                if let Some(ref text) = fsm_3d {
                    let d = fsm::parse(text).map_err(|e| e.to_string())?;
                    self.doc = Some(d);
                }
            }
            self.coupled_system_id = Some(system_id);
            self.design_p = Some(p);
            self.epistemic_theta = Some(theta);
            Ok(json!({
                "analysis": analysis,
                "constraints_pass_p50": pass_p50,
                "constraints_pass_robust_p90": pass_p90,
                "swirl_combustor": swirl_report,
                "synced_to_cad_doc": sync_cad && fsm_3d.is_some(),
                "fsm_3d": fsm_3d,
            }))
        } else {
            Err(format!(
                "solve_coupled_system: unknown system_id {system_id:?}"
            ))
        }
    }

    /// Solve the 4-inch DeadCat FPV Drone + Gemini Dual-Band (`900 MHz` + `2.4 GHz`) Antenna
    /// VNA sweep (`S11`, `S21`, `VSWR`, Smith Chart `Gamma(f)`, radiation efficiency `eta_rad`)
    /// and 3D radiation lobes (`G(theta, phi)`), optionally syncing the 3D `.fsm` drone assembly.
    fn solve_drone_antenna(&mut self, args: Value) -> Result<Value, String> {
        let sync_cad = args
            .get("sync_cad")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let spec = parse_drone_antenna_spec(&args);
        let report = analyze_drone_antenna(&spec);
        let fsm_3d = build_deadcat_drone_fsm(&spec);
        if sync_cad {
            let d = fsm::parse(&fsm_3d).map_err(|e| e.to_string())?;
            self.doc = Some(d);
        }
        Ok(json!({
            "report": report,
            "synced_to_cad_doc": sync_cad,
            "fsm_3d": fsm_3d,
        }))
    }

    /// Solve a general-purpose RF antenna across arbitrary frequency bands (HF/VHF/UHF/ISM/microwave)
    /// and topologies (`dipole`, `monopole`, `patch`, `helical`, `inverted_f`) with optional
    /// conductive enclosure, ground-plane, and radome detuning plus inline matching network.
    fn solve_rf_antenna(&mut self, args: Value) -> Result<Value, String> {
        let include_touchstone = flag(&args, "include_touchstone");
        let auto_match = flag(&args, "auto_match");
        let mut raw = args.get("spec").cloned().unwrap_or(args);
        if let Some(obj) = raw.as_object_mut() {
            obj.remove("include_touchstone");
            obj.remove("auto_match");
        }
        let spec: RfAntennaSpec =
            serde_json::from_value(raw).map_err(|e| format!("solve_rf_antenna: {e}"))?;
        let report = analyze_rf_antenna(&spec)?;
        let mut out = json!({ "report": report });
        if include_touchstone {
            let pts: Vec<TouchstonePoint> = report
                .sweep
                .iter()
                .map(|p| TouchstonePoint {
                    freq_mhz: p.freq_mhz,
                    s11: [p.gamma_re, p.gamma_im],
                    s21: None,
                    s12: None,
                    s22: None,
                    s11_db: p.s11_db,
                    vswr: p.vswr,
                    z_in_ohm: [p.z_re_ohm, p.z_im_ohm],
                    s21_db: None,
                    rollett_k: None,
                })
                .collect();
            let s1p = format_touchstone(
                &pts,
                1,
                report.z0_ohm,
                TouchstoneFormat::Db,
                Some(&format!(
                    "Fieldsmith RF {} antenna @ {:.3} MHz",
                    report.topology, report.freq_center_mhz
                )),
            )?;
            out["touchstone_s1p"] = json!(s1p);
        }
        if auto_match {
            let m = design_impedance_match(&RfMatchSpec {
                freq_mhz: spec.freq_center_mhz,
                z_load_ohm: report.z_at_center_ohm,
                z_source_ohm: Some([report.z0_ohm, 0.0]),
                topology: RfMatchTopology::Auto,
                q_target: None,
                q_inductor: Some(60.0),
                q_capacitor: Some(400.0),
                tolerance_pct: Some(5.0),
            })?;
            let mut matched_spec = spec.clone();
            matched_spec.match_network = m.recommended.elements.clone();
            let matched_report = analyze_rf_antenna(&matched_spec)?;
            out["auto_match"] = json!({
                "match_network": m,
                "matched_report": matched_report,
            });
        }
        Ok(out)
    }

    /// Synthesize exact closed-form L, Pi, and/or T RF impedance matching networks from arbitrary
    /// complex load `z_load_ohm` to `z_source_ohm` at `freq_mhz` with finite-Q insertion loss,
    /// E24 component snapping, and worst-case tolerance corner sensitivity.
    fn match_rf_impedance(&mut self, args: Value) -> Result<Value, String> {
        let mut raw = args.get("spec").cloned().unwrap_or(args);
        if let Some(obj) = raw.as_object_mut() {
            if !obj.contains_key("z_load_ohm") {
                if let Some(rl) = obj.get("r_load_ohm").and_then(Value::as_f64) {
                    let xl = obj.get("x_load_ohm").and_then(Value::as_f64).unwrap_or(0.0);
                    obj.insert("z_load_ohm".into(), json!([rl, xl]));
                }
            }
            if !obj.contains_key("z_source_ohm") {
                if let Some(rs) = obj.get("r_source_ohm").and_then(Value::as_f64) {
                    let xs = obj
                        .get("x_source_ohm")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                    obj.insert("z_source_ohm".into(), json!([rs, xs]));
                }
            }
        }
        let spec: RfMatchSpec =
            serde_json::from_value(raw).map_err(|e| format!("match_rf_impedance: {e}"))?;
        let report = design_impedance_match(&spec)?;
        serde_json::to_value(report).map_err(|e| e.to_string())
    }

    /// Import a Touchstone v1.1 `.s1p` or `.s2p` VNA file (from inline `content` or local file `path`),
    /// compute complex `Z_in(f)`, `VSWR`, return/insertion loss, `-10 dB` bandwidth, and 2-port
    /// Rollett stability `K`, and optionally anchor/compare against an [`RfAntennaSpec`].
    fn import_touchstone(&mut self, args: Value) -> Result<Value, String> {
        let content_inline = args.get("content").and_then(Value::as_str);
        let file_path = args
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let text = if let Some(p) = file_path {
            std::fs::read_to_string(p)
                .map_err(|e| format!("import_touchstone: failed to read {p}: {e}"))?
        } else if let Some(c) = content_inline {
            c.to_string()
        } else {
            return Err("import_touchstone: pass either `content` or `path`".into());
        };
        let ports_hint = args
            .get("ports")
            .and_then(Value::as_u64)
            .map(|v| v as usize)
            .or_else(|| {
                file_path.and_then(|p| {
                    let low = p.to_ascii_lowercase();
                    if low.ends_with(".s2p") {
                        Some(2)
                    } else if low.ends_with(".s1p") {
                        Some(1)
                    } else {
                        None
                    }
                })
            });
        let dataset = parse_touchstone(&text, ports_hint)?;
        let anchor = if let Some(ant_val) = args.get("anchor_antenna") {
            if ant_val.is_null() {
                Value::Null
            } else {
                let ant_spec: RfAntennaSpec = serde_json::from_value(ant_val.clone())
                    .map_err(|e| format!("import_touchstone: anchor_antenna: {e}"))?;
                serde_json::to_value(anchor_touchstone_to_antenna(&dataset, &ant_spec)?)
                    .map_err(|e| e.to_string())?
            }
        } else {
            Value::Null
        };
        Ok(json!({
            "path": file_path,
            "dataset": dataset,
            "anchor_comparison": anchor,
        }))
    }

    /// Export 1-port (`.s1p`) or 2-port (`.s2p`) Touchstone v1.1 ASCII text from explicit `points`,
    /// an inline `antenna` spec, or a `solve_rf_antenna` sweep, optionally writing directly to `path`.
    fn export_touchstone(&mut self, args: Value) -> Result<Value, String> {
        let fmt = match args
            .get("format")
            .and_then(Value::as_str)
            .unwrap_or("DB")
            .trim()
            .to_ascii_uppercase()
            .as_str()
        {
            "DB" => TouchstoneFormat::Db,
            "MA" => TouchstoneFormat::Ma,
            "RI" => TouchstoneFormat::Ri,
            other => {
                return Err(format!(
                    "export_touchstone: invalid format {other:?} (expected DB|MA|RI)"
                ))
            }
        };
        let comment = args.get("comment").and_then(Value::as_str);
        let (points, ports, z0) = if let Some(ant_val) = args.get("antenna") {
            let spec: RfAntennaSpec = serde_json::from_value(ant_val.clone())
                .map_err(|e| format!("export_touchstone: antenna: {e}"))?;
            let rep = analyze_rf_antenna(&spec)?;
            let pts: Vec<TouchstonePoint> = rep
                .sweep
                .into_iter()
                .map(|p| TouchstonePoint {
                    freq_mhz: p.freq_mhz,
                    s11: [p.gamma_re, p.gamma_im],
                    s21: None,
                    s12: None,
                    s22: None,
                    s11_db: p.s11_db,
                    vswr: p.vswr,
                    z_in_ohm: [p.z_re_ohm, p.z_im_ohm],
                    s21_db: None,
                    rollett_k: None,
                })
                .collect();
            (pts, 1usize, rep.z0_ohm)
        } else if let Some(pts_arr) = args.get("points").and_then(Value::as_array) {
            let z0 = args.get("z0_ohm").and_then(Value::as_f64).unwrap_or(50.0);
            let mut has_s21 = false;
            let mut pts = Vec::with_capacity(pts_arr.len());
            for item in pts_arr {
                let f = item
                    .get("freq_mhz")
                    .and_then(Value::as_f64)
                    .ok_or("export_touchstone: each point needs freq_mhz")?;
                let s11 = if let Some(arr) = item.get("s11").and_then(Value::as_array) {
                    C64::new(
                        arr.first().and_then(Value::as_f64).unwrap_or(0.0),
                        arr.get(1).and_then(Value::as_f64).unwrap_or(0.0),
                    )
                } else if let (Some(gr), Some(gi)) = (
                    item.get("gamma_re").and_then(Value::as_f64),
                    item.get("gamma_im").and_then(Value::as_f64),
                ) {
                    C64::new(gr, gi)
                } else if let (Some(zr), Some(zi)) = (
                    item.get("z_re_ohm").and_then(Value::as_f64),
                    item.get("z_im_ohm").and_then(Value::as_f64),
                ) {
                    gamma_from_z(C64::new(zr, zi), z0)
                } else {
                    return Err(
                        "export_touchstone: each point needs s11:[re,im], gamma_re/gamma_im, or z_re_ohm/z_im_ohm"
                            .into(),
                    );
                };
                let parse_opt_c = |key: &str| -> Option<[f64; 2]> {
                    let arr = item.get(key)?.as_array()?;
                    Some([arr.first()?.as_f64()?, arr.get(1)?.as_f64()?])
                };
                let s21 = parse_opt_c("s21");
                if s21.is_some() {
                    has_s21 = true;
                }
                let s12 = parse_opt_c("s12");
                let s22 = parse_opt_c("s22");
                let zin = z_from_gamma(s11, z0);
                pts.push(TouchstonePoint {
                    freq_mhz: f,
                    s11: [s11.re, s11.im],
                    s21,
                    s12,
                    s22,
                    s11_db: s11_db_from_gamma(s11),
                    vswr: vswr_from_gamma(s11),
                    z_in_ohm: [zin.re, zin.im],
                    s21_db: s21.map(|v| s11_db_from_gamma(C64::new(v[0], v[1]))),
                    rollett_k: None,
                });
            }
            let ports = args
                .get("ports")
                .and_then(Value::as_u64)
                .map(|v| v as usize)
                .unwrap_or(if has_s21 { 2 } else { 1 });
            (pts, ports, z0)
        } else {
            return Err("export_touchstone: supply either `points` or `antenna`".into());
        };

        let text = format_touchstone(&points, ports, z0, fmt, comment)?;
        let saved_path = if let Some(p) = args
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let pb = PathBuf::from(p);
            if let Some(parent) = pb.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent).map_err(|e| {
                        format!("export_touchstone: mkdir {}: {e}", parent.display())
                    })?;
                }
            }
            std::fs::write(&pb, text.as_bytes())
                .map_err(|e| format!("export_touchstone: write {}: {e}", pb.display()))?;
            Some(pb.display().to_string())
        } else {
            None
        };
        Ok(json!({
            "ports": ports,
            "z0_ohm": z0,
            "format": fmt.as_str(),
            "points": points.len(),
            "bytes": text.len(),
            "path": saved_path,
            "content": text,
        }))
    }

    /// Solve the CNC Machine Twin: any user-supplied or preset machine plant + tool + cutting
    /// params + toolpath → position-dependent compliance maps (X/Y/Z), estimated modes, swept
    /// radial engagement / chatter risk, per-point deflection field, pre-compensated G-code,
    /// and residual stats. Supports full or partial JSON overrides on `plant`, `tool`, `cutting`,
    /// `thermal`, and `workpiece_material` shorthand.
    fn solve_machine_twin(&mut self, args: Value) -> Result<Value, String> {
        use fieldsmith_solve::machine::{
            compensate, duet_6061_finish_cutting, duet_6061_surfacing_cutting,
            duet_6061_surfacing_tool, duet_home_made, duet_home_made_calibrated, Beam, Cutting,
            Gantry, MachinePlant, Rails, Screws, Section, Spindle, ThermalState, ToolModel,
        };
        let preset_name = args
            .get("preset")
            .and_then(Value::as_str)
            .unwrap_or("duet_home_made");
        let preset_tp = args.get("preset_toolpath").and_then(Value::as_str);
        let is_6061_rough = matches!(preset_name, "duet_6061_surfacing" | "duet-6061-surfacing")
            || matches!(
                preset_tp,
                Some("duet-6061-surfacing" | "duet_6061_surfacing")
            );
        let is_6061_finish = matches!(preset_name, "duet_6061_finish" | "duet-6061-finish")
            || matches!(preset_tp, Some("duet-6061-finish" | "duet_6061_finish"));

        let base_plant: MachinePlant = match preset_name {
            "duet_home_made" | "duet" if !(is_6061_rough || is_6061_finish) => duet_home_made(),
            "duet_home_made"
            | "duet"
            | "duet_home_made_300x320"
            | "duet_calibrated"
            | "duet_home_made_calibrated"
            | "duet_6061_surfacing"
            | "duet-6061-surfacing"
            | "duet_6061_finish"
            | "duet-6061-finish" => duet_home_made_calibrated(),
            "generic_3axis_mill" => MachinePlant {
                name: "Generic 3-Axis Cast-Iron Benchtop Mill (400×250×250 mm)".into(),
                envelope_mm: [400.0, 250.0, 250.0],
                bed_plate_mm: Some([500.0, 300.0, 45.0]),
                gantry: Gantry {
                    x_bridge: Beam {
                        length_mm: 450.0,
                        section: Section::HollowBox {
                            outer: [140.0, 140.0],
                            inner: [110.0, 110.0],
                        },
                        e_mpa: 120_000.0,
                        rho_g_cm3: 7.2,
                        count: 1,
                    },
                    y_beams: Beam {
                        length_mm: 350.0,
                        section: Section::HollowBox {
                            outer: [120.0, 120.0],
                            inner: [94.0, 94.0],
                        },
                        e_mpa: 120_000.0,
                        rho_g_cm3: 7.2,
                        count: 2,
                    },
                    z_ram_stiffness_n_um: 35.0,
                },
                rails: Rails {
                    stiffness_n_um: 140.0,
                    blocks_in_path: 4,
                },
                screws: Screws {
                    root_dia_mm: 16.0,
                    length_mm: 450.0,
                    e_mpa: 210_000.0,
                },
                spindle: Spindle {
                    mass_kg: 12.0,
                    power_kw: 2.2,
                },
            },
            "desktop_router" => MachinePlant {
                name: "Desktop Aluminium-Extrusion CNC Router (300×300×80 mm)".into(),
                envelope_mm: [300.0, 300.0, 80.0],
                bed_plate_mm: None,
                gantry: Gantry {
                    x_bridge: Beam {
                        length_mm: 380.0,
                        section: Section::HollowBox {
                            outer: [80.0, 40.0],
                            inner: [72.0, 32.0],
                        },
                        e_mpa: 69_000.0,
                        rho_g_cm3: 2.7,
                        count: 1,
                    },
                    y_beams: Beam {
                        length_mm: 380.0,
                        section: Section::HollowBox {
                            outer: [40.0, 80.0],
                            inner: [32.0, 72.0],
                        },
                        e_mpa: 69_000.0,
                        rho_g_cm3: 2.7,
                        count: 2,
                    },
                    z_ram_stiffness_n_um: 6.0,
                },
                rails: Rails {
                    stiffness_n_um: 30.0,
                    blocks_in_path: 4,
                },
                screws: Screws {
                    root_dia_mm: 10.0,
                    length_mm: 380.0,
                    e_mpa: 210_000.0,
                },
                spindle: Spindle {
                    mass_kg: 2.2,
                    power_kw: 0.8,
                },
            },
            other if args.get("plant").is_some_and(|p| !p.is_null()) => {
                let _ = other;
                duet_home_made_calibrated()
            }
            other => {
                return Err(format!(
                    "unknown machine preset '{other}' (expected duet_home_made, duet_home_made_calibrated, duet_6061_surfacing, duet_6061_finish, generic_3axis_mill, or desktop_router — or supply `plant`)"
                ))
            }
        };

        let plant: MachinePlant = match args.get("plant") {
            Some(p) if !p.is_null() => {
                let mut merged = serde_json::to_value(&base_plant).map_err(|e| e.to_string())?;
                merge_json_object(&mut merged, p);
                serde_json::from_value(merged).map_err(|e| format!("invalid plant: {e}"))?
            }
            _ => base_plant,
        };

        let base_tool = if is_6061_rough || is_6061_finish {
            duet_6061_surfacing_tool()
        } else {
            ToolModel::default()
        };
        let tool: ToolModel = match args.get("tool") {
            Some(t) if !t.is_null() => {
                let mut merged = serde_json::to_value(&base_tool).map_err(|e| e.to_string())?;
                merge_json_object(&mut merged, t);
                serde_json::from_value(merged).map_err(|e| format!("invalid tool: {e}"))?
            }
            _ => base_tool,
        };

        let mut base_cutting = if is_6061_finish {
            duet_6061_finish_cutting()
        } else if is_6061_rough {
            duet_6061_surfacing_cutting()
        } else {
            Cutting::default()
        };
        if let Some(mat_name) = args.get("workpiece_material").and_then(Value::as_str) {
            let kc = match mat_name.trim().to_ascii_lowercase().as_str() {
                "al6061" | "al6061_t6" | "6061" | "aluminium" | "aluminum" => 800.0,
                "al7075" | "al7075_t6" | "7075" => 920.0,
                "steel" | "steel_1018" | "mild_steel" => 2100.0,
                "ss316l" | "ss304" | "stainless" => 2550.0,
                "ti64" | "titanium" => 1750.0,
                "brass" | "c360" => 780.0,
                "g10" | "g10_fr4" | "fr4" => 420.0,
                "cfrp" | "carbon_fibre" | "carbon_fiber" => 480.0,
                "delrin" | "pom" | "acetal" | "acrylic" | "pmma" => 260.0,
                "hardwood" | "wood" | "plywood" => 180.0,
                other => {
                    return Err(format!(
                        "solve_machine_twin: unknown workpiece_material {other:?} (supply cutting.kc_mpa explicitly or use al6061|al7075|steel|ss316l|ti64|brass|g10|cfrp|delrin|hardwood)"
                    ))
                }
            };
            base_cutting.kc_mpa = kc;
        }
        let cutting: Cutting = match args.get("cutting") {
            Some(c) if !c.is_null() => {
                let mut merged = serde_json::to_value(&base_cutting).map_err(|e| e.to_string())?;
                merge_json_object(&mut merged, c);
                serde_json::from_value(merged).map_err(|e| format!("invalid cutting: {e}"))?
            }
            _ => base_cutting,
        };
        let thermal: Option<ThermalState> = match args.get("thermal") {
            Some(t) if !t.is_null() => {
                let mut merged =
                    serde_json::to_value(ThermalState::default()).map_err(|e| e.to_string())?;
                merge_json_object(&mut merged, t);
                Some(serde_json::from_value(merged).map_err(|e| format!("invalid thermal: {e}"))?)
            }
            _ => None,
        };
        let default_tp = if is_6061_finish {
            "duet-6061-finish"
        } else if is_6061_rough {
            "duet-6061-surfacing"
        } else {
            "exokey-clamp"
        };
        let gcode = match args.get("gcode").and_then(Value::as_str) {
            Some(g) => g.to_string(),
            None => match preset_tp.unwrap_or(default_tp) {
                "exokey-clamp" => include_str!("../../fieldsmith-verify/examples/fixtures/exokey_clamp_op1.gcode").to_string(),
                "duet-6061-surfacing" | "duet_6061_surfacing" => {
                    include_str!("../../fieldsmith-verify/examples/fixtures/duet_6061_surfacing_op1b.gcode").to_string()
                }
                "duet-6061-finish" | "duet_6061_finish" => {
                    include_str!("../../fieldsmith-verify/examples/fixtures/duet_6061_finish_op1c.gcode").to_string()
                }
                other => return Err(format!("unknown preset_toolpath '{other}' (expected exokey-clamp, duet-6061-surfacing, or duet-6061-finish, or supply gcode)")),
            },
        };
        let model_error_frac = args
            .get("model_error_frac")
            .and_then(Value::as_f64)
            .unwrap_or(0.15);
        let map_n = args.get("map_n").and_then(Value::as_u64).unwrap_or(31) as usize;
        let result = compensate(
            &plant,
            &tool,
            &cutting,
            &gcode,
            model_error_frac,
            map_n,
            map_n,
            thermal.as_ref(),
        );
        Ok(json!({
            "plant_name": plant.name,
            "stats": result.stats,
            "engagement": result.engagement,
            "modes": result.modes,
            "loops": result.loops,
            "compliance_map": result.compliance_map,
            "compliance_map_x": result.compliance_map_x,
            "compliance_map_y": result.compliance_map_y,
            "thermal_peak_um": result.thermal_peak_um,
            "residual_floor_um": result.residual_floor_um,
            "compensated_gcode": result.compensated_gcode,
        }))
    }

    /// Optimise the 4-inch DeadCat FPV Drone + Gemini Dual-Band Antenna geometry (`cfrp_standoff_mm`,
    /// `elevation_above_plate_mm`, `low_band_arm_length_mm`, `high_band_arm_length_mm`,
    /// `diversity_skew_deg`, `dielectric_pod_wall_mm`) and L-network impedance matching, and sync
    /// the optimised 3D `.fsm` drone assembly into the session document.
    fn optimise_drone_antenna(&mut self, args: Value) -> Result<Value, String> {
        let sync_cad = args
            .get("sync_cad")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let max_iters = args
            .get("iterations")
            .and_then(Value::as_u64)
            .unwrap_or(8)
            .clamp(1, 25) as usize;
        let spec = if args.get("preset").and_then(Value::as_str) == Some("unoptimised_tucked")
            || args.as_object().map(|o| o.is_empty()).unwrap_or(true)
        {
            DroneAntennaDesignSpec::unoptimised_tucked_preset()
        } else {
            parse_drone_antenna_spec(&args)
        };
        let opt = optimise_drone_antenna(&spec, max_iters);
        if sync_cad {
            let d = fsm::parse(&opt.fsm_3d).map_err(|e| e.to_string())?;
            self.doc = Some(d);
        }
        Ok(json!({
            "initial_report": opt.initial_report,
            "optimised_report": opt.optimised_report,
            "iterations": opt.iterations,
            "synced_to_cad_doc": sync_cad,
            "fsm_3d": opt.fsm_3d,
        }))
    }

    /// Take `steps` (default `1`) automatic Sparse Adjoint `-dΦ/dp` design optimisation steps
    /// on a [`CoupledEngineeringSystem`], updating `design_p` and synthesising the updated
    /// 3D `.fsm` CAD twin into the session document.
    fn optimise_coupled_system(&mut self, args: Value) -> Result<Value, String> {
        let doc_decl_id = self
            .doc
            .as_ref()
            .and_then(|d| d.system_block.as_ref().map(|s| s.id.clone()));
        let doc_coupled_id = self.doc.as_ref().and_then(|d| d.coupled_system.clone());
        let system_id = args
            .get("system_id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| doc_decl_id.clone())
            .or(doc_coupled_id)
            .or_else(|| self.coupled_system_id.clone())
            .unwrap_or_else(|| "pilkington_float_bath_cvd_coater_v1".to_string());
        let steps = args
            .get("steps")
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .clamp(1, 20) as usize;
        let sync_cad = args
            .get("sync_cad")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let req_p: Option<Vec<f64>> = args
            .get("design_p")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .or_else(|| self.design_p.clone());
        let req_theta: Option<Vec<f64>> = args
            .get("epistemic_theta")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .or_else(|| self.epistemic_theta.clone());

        if doc_decl_id.as_deref() == Some(system_id.as_str()) {
            let doc_clone = self.doc.clone().expect("checked doc_decl_id");
            let sys = DeclarativeCoupledSystem::from_document(&doc_clone)?;
            let explicit_p: Option<Vec<f64>> = args
                .get("design_p")
                .and_then(|v| serde_json::from_value(v.clone()).ok());
            let explicit_theta: Option<Vec<f64>> = args
                .get("epistemic_theta")
                .and_then(|v| serde_json::from_value(v.clone()).ok());
            let cfg = sys.engine_config();
            return self.run_adjoint_optimisation_loop(
                &sys,
                &cfg,
                explicit_p,
                explicit_theta,
                steps,
                sync_cad,
            );
        }

        if system_id == "pilkington_float_bath_cvd_coater_v1" {
            let case = CffCase::uk5_reference()?;
            let sys = FloatBathCoaterDesignSystem::new(case, 10);
            let cfg = EngineConfig {
                dt_s: 3.0,
                num_bdf_steps: 1,
                max_newton_iters: 5,
                newton_tol: 1e-8,
                state_fd_eps: 1e-6,
            };
            self.run_adjoint_optimisation_loop(&sys, &cfg, req_p, req_theta, steps, sync_cad)
        } else if system_id == "regen_nozzle_h2_v1" {
            let sys = RegenerativeCooledNozzleSystem::default();
            let cfg = EngineConfig::default();
            self.run_adjoint_optimisation_loop(&sys, &cfg, req_p, req_theta, steps, sync_cad)
        } else if system_id == "solar_candle_ignition_v1" {
            let sys = SolarCandleIgnitionSystem;
            let cfg = EngineConfig::default();
            self.run_adjoint_optimisation_loop(&sys, &cfg, req_p, req_theta, steps, sync_cad)
        } else if system_id == "jwst_fastener_fixing_envelope_v1" {
            let sys = FastenerFixingSystem::new();
            let cfg = EngineConfig::default();
            self.run_adjoint_optimisation_loop(&sys, &cfg, req_p, req_theta, steps, sync_cad)
        } else if system_id == "deadcat_4in_gemini_antenna_v1" {
            let sys = DeadCatGeminiAntennaSystem::new();
            let cfg = EngineConfig::default();
            self.run_adjoint_optimisation_loop(&sys, &cfg, req_p, req_theta, steps, sync_cad)
        } else if system_id == "annular_swirl_spray_combustor_v1" {
            let sys = AnnularSwirlSprayCombustorSystem::default();
            let cfg = EngineConfig::default();
            self.run_adjoint_optimisation_loop(&sys, &cfg, req_p, req_theta, steps, sync_cad)
        } else {
            Err(format!(
                "optimise_coupled_system: unknown system_id {system_id:?}"
            ))
        }
    }

    fn run_adjoint_optimisation_loop<S: CoupledEngineeringSystem>(
        &mut self,
        sys: &S,
        cfg: &EngineConfig,
        req_p: Option<Vec<f64>>,
        req_theta: Option<Vec<f64>>,
        steps: usize,
        sync_cad: bool,
    ) -> Result<Value, String> {
        let dps = sys.design_parameters();
        let obj_descs = sys.objective_descriptors();
        let mut p = req_p
            .filter(|v| v.len() == dps.len())
            .unwrap_or_else(|| sys.nominal_design_vector());
        let theta = req_theta
            .filter(|v| v.len() == sys.epistemic_parameters().len())
            .unwrap_or_else(|| sys.nominal_epistemic_vector());

        let initial_p = p.clone();
        let mut initial_objectives = Vec::new();
        let mut last_analysis: Option<SystemAnalysisResult> = None;

        for step_idx in 0..steps {
            let analysis = MonolithicSystemEngine::solve_and_analyze(sys, cfg, &p, &theta)?;
            if step_idx == 0 {
                initial_objectives = analysis.objectives.clone();
            }
            p = compute_adjoint_step(&dps, &obj_descs, &p, &analysis);
            last_analysis = Some(analysis);
        }

        let final_analysis = MonolithicSystemEngine::solve_and_analyze(sys, cfg, &p, &theta)?;
        let pass_p50 = final_analysis.all_constraints_satisfied_p50(&obj_descs);
        let pass_p90 = final_analysis.all_constraints_satisfied_robust_p90(&obj_descs);
        let fsm_3d = sys.build_3d_fsm_from_state(&final_analysis.state, &p, &theta);
        if sync_cad {
            if let Some(ref text) = fsm_3d {
                let d = fsm::parse(text).map_err(|e| e.to_string())?;
                self.doc = Some(d);
            }
        }
        self.coupled_system_id = Some(sys.system_id().to_string());
        self.design_p = Some(p.clone());
        self.epistemic_theta = Some(theta);

        let _ = last_analysis;
        Ok(json!({
            "system_id": sys.system_id(),
            "steps": steps,
            "initial_design_p": initial_p,
            "final_design_p": p,
            "initial_objectives": initial_objectives,
            "final_objectives": final_analysis.objectives,
            "constraints_pass_p50": pass_p50,
            "constraints_pass_robust_p90": pass_p90,
            "synced_to_cad_doc": sync_cad && fsm_3d.is_some(),
            "fsm_3d": fsm_3d,
            "analysis": final_analysis,
        }))
    }

    /// Discover other Fieldsmith compute servers (`fieldsmith-mcp --serve`) on the local subnet,
    /// loopback, or Tailscale/WireGuard interfaces via UDP broadcast (`:18790`) and parallel
    /// `/api/health` TCP probes. Returns peers sorted by highest thread count and lowest latency.
    fn discover_compute_peers(&mut self, args: Value) -> Result<Value, String> {
        let ports: Vec<u16> = args
            .get("ports")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_u64)
                    .filter_map(|p| u16::try_from(p).ok())
                    .collect()
            })
            .filter(|v: &Vec<u16>| !v.is_empty())
            .unwrap_or_else(|| vec![8080, 18789]);
        let timeout_ms = args
            .get("timeout_ms")
            .and_then(Value::as_u64)
            .unwrap_or(180);
        let extra_hosts: Vec<String> = args
            .get("extra_hosts")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let include_subnet = args
            .get("include_subnet_sweep")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let peers = http::discover_peers(&ports, timeout_ms, &extra_hosts, include_subnet);
        Ok(json!({
            "peers": peers,
            "active_remote_compute_url": self.remote_compute_url,
            "local_hostname": http::local_hostname(),
            "local_threads": std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1),
        }))
    }

    /// Connect this Fieldsmith instance to an external Fieldsmith compute server (e.g. a
    /// workstation running `fieldsmith-mcp --serve 0.0.0.0:8080`) by URL or `"auto"` (which
    /// selects the discovered peer with the highest thread count), syncing the current `.fsm`
    /// workspace and routing heavy `solve` calls to the remote peer.
    fn connect_compute_peer(&mut self, args: Value) -> Result<Value, String> {
        let url_arg = args
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("auto")
            .trim();
        if url_arg.is_empty() || url_arg == "none" || url_arg == "disconnect" {
            return self.disconnect_compute_peer(json!({}));
        }
        let target_url = if url_arg == "auto" {
            let extra_hosts: Vec<String> = args
                .get("extra_hosts")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let peers = http::discover_peers(&[8080, 18789], 180, &extra_hosts, true);
            peers.into_iter().next().map(|p| p.url).ok_or_else(|| {
                "connect_compute_peer: no Fieldsmith compute peers discovered".to_string()
            })?
        } else {
            let (_, _, norm) = http::parse_http_host_port(url_arg)?;
            norm
        };
        let (host, port, norm_url) = http::parse_http_host_port(&target_url)?;
        let peer_info = http::probe_peer_health(&host, port, 1500, "connect").ok_or_else(|| {
            format!("connect_compute_peer: failed to reach {norm_url}/api/health")
        })?;
        let sync_payload = json!({
            "actor": http::local_hostname(),
            "last_tool": "connect_compute_peer",
            "summary": format!("Synced workspace from {} to compute peer {}", http::local_hostname(), peer_info.hostname),
            "doc_fsm": self.doc.as_ref().map(fsm::print),
            "coupled_system_id": self.coupled_system_id,
            "design_p": self.design_p,
            "epistemic_theta": self.epistemic_theta,
        });
        let _ = http::http_request_json(
            &norm_url,
            "POST",
            "/api/workspace",
            Some(&sync_payload.to_string()),
            2000,
        );
        self.remote_compute_url = Some(norm_url.clone());
        Ok(json!({
            "status": "connected",
            "remote_compute_url": norm_url,
            "peer": peer_info,
        }))
    }

    /// Disconnect from any attached external Fieldsmith compute server and return to local execution.
    fn disconnect_compute_peer(&mut self, _args: Value) -> Result<Value, String> {
        let prev = self.remote_compute_url.take();
        Ok(json!({
            "status": "disconnected",
            "previous_remote_compute_url": prev,
            "remote_compute_url": null,
        }))
    }
}

fn compute_adjoint_step(
    design_parameters: &[DesignParameter],
    objectives: &[ObjectiveDescriptor],
    design_p: &[f64],
    analysis: &SystemAnalysisResult,
) -> Vec<f64> {
    let mut next_p = design_p.to_vec();
    for (k, dp) in design_parameters.iter().enumerate() {
        let span = dp.max_bound - dp.min_bound;
        let mut grad_norm: f64 = 0.0;
        for (m, obj) in objectives.iter().enumerate() {
            let val = analysis.objectives[m];
            let scale = val.abs().max(1.0);
            let g = analysis
                .design_sensitivities
                .get(m)
                .and_then(|row| row.get(k))
                .copied()
                .unwrap_or(0.0)
                * (span / scale);
            match obj.kind {
                ObjectiveKind::Minimize => {
                    grad_norm += g;
                }
                ObjectiveKind::Maximize => {
                    grad_norm -= g;
                }
                ObjectiveKind::UpperLimit(lim) => {
                    if val > lim {
                        grad_norm += 2.5 * g;
                    } else {
                        grad_norm += 0.35 * g;
                    }
                }
                ObjectiveKind::LowerLimit(lim) => {
                    if val < lim {
                        grad_norm -= 2.5 * g;
                    }
                }
                ObjectiveKind::TargetBand { min, max } => {
                    let mid = 0.5 * (min + max);
                    if val < min {
                        grad_norm -= 2.5 * g;
                    } else if val > max {
                        grad_norm += 2.5 * g;
                    } else {
                        grad_norm += 0.25 * (val - mid).signum() * g;
                    }
                }
            }
        }
        if grad_norm.abs() > 1e-9 {
            let step = -0.08 * span * grad_norm.clamp(-1.0, 1.0);
            next_p[k] = (next_p[k] + step).clamp(dp.min_bound, dp.max_bound);
        }
    }
    next_p
}

fn merge_json_object(base: &mut Value, patch: &Value) {
    match (base, patch) {
        (Value::Object(b), Value::Object(p)) => {
            for (k, v) in p {
                if let Some(existing) = b.get_mut(k) {
                    merge_json_object(existing, v);
                } else {
                    b.insert(k.clone(), v.clone());
                }
            }
        }
        (b, p) => {
            *b = p.clone();
        }
    }
}

/// Normalize ergonomic MCP JSON shorthands into the exact [`DeclarativeSystem`] serde schema:
/// - `states[*].init` -> `init_expr` (accepting numbers or expression strings)
/// - `designs[*].bounds: [min, max]` -> `min`, `max`
/// - `epistemics[*].bounds: [min, max]` -> `min`, `max` (or defaults `nominal ± 5*sigma`)
/// - `objectives[*].kind` string shorthand (`"minimize"`, `"maximize"`, `"upper"` + `limit`,
///   `"lower"` + `limit`, `"band"` + `min`/`max`) -> tagged `DeclObjKind` object.
fn normalize_declarative_system_json(mut raw: Value) -> Result<Value, String> {
    let Some(obj) = raw.as_object_mut() else {
        return Err("upsert_system_block: expected a JSON object".into());
    };
    obj.remove("extract_3d_lets");
    obj.remove("solve_now");
    obj.remove("sync_cad");
    obj.remove("dofs");
    obj.remove("h");
    obj.remove("clear");

    if let Some(states) = obj.get_mut("states").and_then(Value::as_array_mut) {
        for st in states {
            if let Some(sm) = st.as_object_mut() {
                if !sm.contains_key("init_expr") {
                    if let Some(init_v) = sm.remove("init") {
                        let s = match init_v {
                            Value::String(s) => s,
                            Value::Number(n) => n.to_string(),
                            other => other.to_string(),
                        };
                        sm.insert("init_expr".into(), Value::String(s));
                    } else {
                        sm.insert("init_expr".into(), Value::String("0".into()));
                    }
                }
            }
        }
    }
    if let Some(designs) = obj.get_mut("designs").and_then(Value::as_array_mut) {
        for dp in designs {
            if let Some(dm) = dp.as_object_mut() {
                if let Some(bounds) = dm.remove("bounds").and_then(|v| v.as_array().cloned()) {
                    if bounds.len() == 2 {
                        dm.entry("min").or_insert_with(|| bounds[0].clone());
                        dm.entry("max").or_insert_with(|| bounds[1].clone());
                    }
                }
            }
        }
    }
    if let Some(eps) = obj.get_mut("epistemics").and_then(Value::as_array_mut) {
        for ep in eps {
            if let Some(em) = ep.as_object_mut() {
                if let Some(bounds) = em.remove("bounds").and_then(|v| v.as_array().cloned()) {
                    if bounds.len() == 2 {
                        em.entry("min").or_insert_with(|| bounds[0].clone());
                        em.entry("max").or_insert_with(|| bounds[1].clone());
                    }
                }
                let nom = em.get("nominal").and_then(Value::as_f64).unwrap_or(0.0);
                let sig = em
                    .get("sigma")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.1)
                    .max(1e-6);
                em.entry("min").or_insert_with(|| json!(nom - 5.0 * sig));
                em.entry("max").or_insert_with(|| json!(nom + 5.0 * sig));
            }
        }
    }
    if let Some(objs) = obj.get_mut("objectives").and_then(Value::as_array_mut) {
        for ob in objs {
            if let Some(om) = ob.as_object_mut() {
                if let Some(kind_str) = om
                    .get("kind")
                    .and_then(Value::as_str)
                    .map(|s| s.to_ascii_lowercase())
                {
                    let lim = om.remove("limit").and_then(|v| v.as_f64());
                    let bmin = om.remove("min").and_then(|v| v.as_f64());
                    let bmax = om.remove("max").and_then(|v| v.as_f64());
                    let tagged = match kind_str.as_str() {
                        "minimize" => json!({ "kind": "minimize" }),
                        "maximize" => json!({ "kind": "maximize" }),
                        "upper" => json!({ "kind": "upper", "limit": lim.unwrap_or(0.0) }),
                        "lower" => json!({ "kind": "lower", "limit": lim.unwrap_or(0.0) }),
                        "band" => json!({
                            "kind": "band",
                            "min": bmin.unwrap_or(0.0),
                            "max": bmax.unwrap_or(1.0)
                        }),
                        other => {
                            return Err(format!(
                                "upsert_system_block: unknown objective kind {other:?} (expected minimize|maximize|upper|lower|band)"
                            ))
                        }
                    };
                    om.insert("kind".into(), tagged);
                }
            }
        }
    }
    Ok(raw)
}

fn json_err(code: i32, message: &str) -> Value {
    json!({"code": code, "message": message})
}

fn err_reply(id: Value, code: i32, message: &str) -> String {
    json!({"jsonrpc": "2.0", "id": id, "error": json_err(code, message)}).to_string()
}

fn flag(args: &Value, key: &str) -> bool {
    args.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn has_mesh_nodes(d: &Document) -> bool {
    fn rec(nodes: &[fieldsmith_doc::Node]) -> bool {
        nodes.iter().any(|n| {
            matches!(n.kind, NodeKind::Mesh { .. })
                || match &n.kind {
                    NodeKind::Group { children, .. } => rec(children),
                    _ => false,
                }
        })
    }
    rec(&d.root)
}

fn doc_summary(d: &Document) -> Value {
    json!({
        "name": d.name,
        "shapes": d.node_ids().len(),
        "regions": d.regions.len(),
        "supports": d.supports.len(),
        "contacts": d.contacts.len(),
        "loads": d.loads.len(),
        "temperatures": d.temperatures.len(),
        "missing_grids": missing_grids(d),
        "problems": d.validate(),
    })
}

const NO_DOC: &str =
    "no document open — call `open` with doc (.fsm text) or docz (base64 .fsmz) first";

fn text_field(key: &str, args: &Value) -> Result<String, String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| format!("{key}: expected a string"))
}

fn number_field(key: &str, args: &Value) -> Result<f64, String> {
    args.get(key)
        .and_then(Value::as_f64)
        .ok_or_else(|| format!("{key}: expected a number"))
}

/// A required field deserialized into its typed form — the same serde the document
/// parser applies to the equivalent .fsm text lines.
fn field<T: serde::de::DeserializeOwned>(key: &str, args: &Value) -> Result<T, String> {
    match args.get(key) {
        Some(v) => serde_json::from_value(v.clone()).map_err(|e| format!("{key}: {e}")),
        None => Err(format!("missing field: {key}")),
    }
}

fn case_or_default(args: &Value, default: &str) -> String {
    args.get("case")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| default.to_string())
}

fn parse_profile_vertices(val: Option<&Value>) -> Result<Vec<ProfileVertex>, String> {
    let arr = val.and_then(Value::as_array).ok_or_else(|| {
        "profile: expected an array of [x, y] or {x, y, bulge} vertices".to_string()
    })?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        if let Some(coords) = item.as_array() {
            if coords.len() < 2 {
                return Err("profile vertex array must have at least [x, y]".into());
            }
            let x = coords[0]
                .as_f64()
                .ok_or("profile vertex x must be a number")?;
            let y = coords[1]
                .as_f64()
                .ok_or("profile vertex y must be a number")?;
            let bulge = coords.get(2).and_then(Value::as_f64).unwrap_or(0.0);
            out.push(ProfileVertex { x, y, bulge });
        } else if let Some(obj) = item.as_object() {
            let x = obj
                .get("x")
                .and_then(Value::as_f64)
                .ok_or("profile vertex missing numeric 'x'")?;
            let y = obj
                .get("y")
                .and_then(Value::as_f64)
                .ok_or("profile vertex missing numeric 'y'")?;
            let bulge = obj.get("bulge").and_then(Value::as_f64).unwrap_or(0.0);
            out.push(ProfileVertex { x, y, bulge });
        } else {
            return Err("profile vertex must be [x, y, bulge?] or {x, y, bulge?}".into());
        }
    }
    if out.len() < 2 {
        return Err("profile requires at least 2 vertices".into());
    }
    Ok(out)
}

fn parse_drone_antenna_spec(args: &Value) -> DroneAntennaDesignSpec {
    let mut s = if args.get("preset").and_then(Value::as_str) == Some("unoptimised_tucked") {
        DroneAntennaDesignSpec::unoptimised_tucked_preset()
    } else {
        DroneAntennaDesignSpec::default()
    };
    if let Some(t) = args.get("topology").and_then(Value::as_str) {
        s.topology = DroneAntennaTopology::from_str_id(t);
    }
    if let Some(v) = args.get("target_low_freq_ghz").and_then(Value::as_f64) {
        s.target_low_freq_ghz = v;
    }
    if let Some(v) = args.get("target_high_freq_ghz").and_then(Value::as_f64) {
        s.target_high_freq_ghz = v;
    }
    if let Some(v) = args.get("cfrp_standoff_mm").and_then(Value::as_f64) {
        s.cfrp_standoff_mm = v;
    }
    if let Some(v) = args.get("low_band_arm_length_mm").and_then(Value::as_f64) {
        s.low_band_arm_length_mm = v;
    }
    if let Some(v) = args.get("high_band_arm_length_mm").and_then(Value::as_f64) {
        s.high_band_arm_length_mm = v;
    }
    if let Some(v) = args.get("diversity_skew_deg").and_then(Value::as_f64) {
        s.diversity_skew_deg = v;
    }
    if let Some(v) = args.get("elevation_above_plate_mm").and_then(Value::as_f64) {
        s.elevation_above_plate_mm = v;
    }
    if let Some(v) = args.get("dielectric_pod_wall_mm").and_then(Value::as_f64) {
        s.dielectric_pod_wall_mm = v;
    }
    if let Some(v) = args.get("pod_eps_r").and_then(Value::as_f64) {
        s.pod_eps_r = v;
    }
    if let Some(v) = args.get("pod_loss_tan").and_then(Value::as_f64) {
        s.pod_loss_tan = v;
    }
    if let Some(v) = args
        .get("cfrp_conductivity_s_per_m")
        .and_then(Value::as_f64)
    {
        s.cfrp_conductivity_s_per_m = v;
    }
    if let Some(v) = args.get("wheelbase_mm").and_then(Value::as_f64) {
        s.wheelbase_mm = v;
    }
    if let Some(v) = args.get("match_series_nh").and_then(Value::as_f64) {
        s.match_series_nh = v;
    }
    if let Some(v) = args.get("match_shunt_pf").and_then(Value::as_f64) {
        s.match_shunt_pf = v;
    }
    if let Some(v) = args.get("tx_power_mw").and_then(Value::as_f64) {
        s.tx_power_mw = v;
    }
    s
}

/// The tool catalogue, parsed once. Named exactly; the schemas state the typed shapes
/// the handlers deserialize into, and every tool automatically accepts optional
/// `session_id` and `workspace_path` routing keys for multi-project isolation.
fn tools_catalog() -> &'static Value {
    static TOOLS: OnceLock<Value> = OnceLock::new();
    TOOLS.get_or_init(|| {
        let mut val: Value = serde_json::from_str(TOOLS_JSON)
            .expect("the tool catalogue is a constant with known-good JSON");
        if let Some(arr) = val.as_array_mut() {
            for tool in arr {
                if let Some(schema) = tool.get_mut("inputSchema").and_then(Value::as_object_mut) {
                    if schema.get("additionalProperties") == Some(&Value::Bool(false)) {
                        schema.remove("additionalProperties");
                    }
                    let props = schema
                        .entry("properties".to_string())
                        .or_insert_with(|| json!({}));
                    if let Some(pmap) = props.as_object_mut() {
                        pmap.entry("session_id".to_string()).or_insert_with(|| {
                            json!({
                                "type": "string",
                                "description": "Optional isolated project session id (e.g. 'darter', 'esp138d-re', 'lr2021-elrs'); defaults to active session."
                            })
                        });
                        pmap.entry("workspace_path".to_string()).or_insert_with(|| {
                            json!({
                                "type": "string",
                                "description": "Optional explicit project directory or .json workspace file path for isolated persistence."
                            })
                        });
                    }
                }
            }
        }
        val
    })
}

impl Default for Server {
    fn default() -> Self {
        Self::new()
    }
}

const TOOLS_JSON: &str = r#"[
 {"name":"open","description":"Open the session's document from `.fsm` text (`doc`/`fsm`), base64 `.fsmz` (`docz`), or a repository file `path` (`.fsm` or `.fsmz`).","inputSchema":{"type":"object","properties":{"doc":{"type":"string"},"fsm":{"type":"string"},"docz":{"type":"string"},"path":{"type":"string"}}}},
 {"name":"save","description":"Save the active session document to a caller-specified repository file `path` as canonical `.fsm` text or `.fsmz` archive (inferred from extension or `format`).","inputSchema":{"type":"object","required":["path"],"properties":{"path":{"type":"string"},"format":{"type":"string","enum":["fsm","fsmz"]},"create_dirs":{"type":"boolean"}}}},
 {"name":"manage_sessions","description":"List, inspect (`current`), switch (`use`), or remove (`delete`) isolated multi-project MCP sessions backed by per-session workspace files.","inputSchema":{"type":"object","properties":{"action":{"type":"string","enum":["list","current","use","delete"]},"session_id":{"type":"string"},"workspace_path":{"type":"string"}}}},
 {"name":"new_document","description":"Reset the session workspace to a fresh empty .fsm document with optional `name` and `material`.","inputSchema":{"type":"object","properties":{"name":{"type":"string"},"material":{"type":"string"}}}},
 {"name":"inspect","description":"The open document's analysis setup: regions, supports, loads, temperatures, convections, heat fluxes, custom materials, coupled system, asserts, fill, solve settings, validate problems, missing mesh grids.","inputSchema":{"type":"object","additionalProperties":false}},
 {"name":"list_shapes","description":"Inspect the open document's 3D CSG/SDF shape tree (`shapes`), `lets` variables, and `consumed` expressions.","inputSchema":{"type":"object","additionalProperties":false}},
 {"name":"upsert_shape","description":"Create or update a 3D CAD primitive or profile-swept shape (`box`, `cylinder`, `sphere`, `capsule`, `torus`, `extrude`, `revolve`) in the open document's root CSG/SDF tree.","inputSchema":{"type":"object","required":["kind"],"properties":{"id":{"type":"string"},"kind":{"type":"string","enum":["box","cylinder","sphere","capsule","torus","extrude","revolve"]},"op":{"type":"string","enum":["add","subtract","intersect"]},"blend":{"type":"number"},"at":{"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3},"rotate":{"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3},"size":{"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3},"radius":{"type":"number"},"height":{"type":"number"},"length":{"type":"number"},"major":{"type":"number"},"minor":{"type":"number"},"round":{"type":"number"},"angle":{"type":"number"},"profile":{"type":"array","items":{"type":["object","array"]}},"color":{"type":"string"},"material":{"type":"string"},"suppressed":{"type":"boolean"}}}},
 {"name":"insert_fixing","description":"Insert an engineering fixing (`self_tapping_screw`, `hex_head_screw`, `hex_cap_bolt`, `washer`, `hex_nut`, `nyloc_nut`, or `hook_clip_box`) onto any face (`top`, `bottom`, `px`, `nx`, `py`, `ny`) and pattern (`edge`, `center`, `flange_4_corners`, `bolt_circle`, `sketch_points`) of a host part, automatically drilling/tapping/counterboring, adding optional ISO 7089 washer & mated hex/nyloc nut, binding `let` preload + optional `preload_cv` epistemic UQ, and calculating `T_min` / `T_max` / holdable forces.","inputSchema":{"type":"object","properties":{"kind":{"type":"string","enum":["self_tapping_screw","hex_head_screw","hex_cap_bolt","washer","hex_nut","nyloc_nut","hook_clip_box"]},"size":{"type":"string","enum":["M2.5","M3","M4","M5","M6","M8"]},"engagement_mm":{"type":"number"},"at":{"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3},"id_prefix":{"type":"string"},"host_id":{"type":"string"},"host_face":{"type":"string","enum":["top","bottom","px","nx","py","ny","pz","nz","side"]},"placement_mode":{"type":"string","enum":["edge","center","flange_4_corners","bolt_circle","sketch_points"]},"dx_edge_mm":{"type":"number"},"dy_edge_mm":{"type":"number"},"u_offset_mm":{"type":"number"},"v_offset_mm":{"type":"number"},"flange_inset_x_mm":{"type":"number"},"flange_inset_y_mm":{"type":"number"},"bolt_circle_radius_mm":{"type":"number"},"bolt_circle_count":{"type":"integer"},"bolt_circle_start_deg":{"type":"number"},"custom_points_uv":{"type":"array","items":{"type":"object","required":["u","v"],"properties":{"u":{"type":"number"},"v":{"type":"number"}}}},"group_in_tree":{"type":"boolean"},"associate_with_host_group":{"type":"boolean"},"bind_surface_lets":{"type":"boolean"},"include_washer":{"type":"boolean"},"associated_nut":{"type":"string","enum":["none","hex_nut","nyloc_nut"]},"preload_cv":{"type":"number"},"fastener_material":{"type":"string"},"substrate_material":{"type":"string"},"vibration_g":{"type":"number"},"payload_mass_kg":{"type":"number"}}}},
 {"name":"reconfigure_fixing","description":"Reconfigure an existing bolt or screw stack (`selected_node_id`) in-place: toggle ISO 7089 bearing washer (`include_washer`), change mated nut (`none`, `hex_nut`, `nyloc_nut`), or change `fastener_material`, keeping 3D CSG geometry, `let` preload, and `LoadKind::Preload` synchronized.","inputSchema":{"type":"object","required":["selected_node_id"],"properties":{"selected_node_id":{"type":"string"},"include_washer":{"type":"boolean"},"associated_nut":{"type":"string","enum":["none","hex_nut","nyloc_nut"]},"fastener_material":{"type":"string"}}}},
 {"name":"evaluate_fixing","description":"Evaluate first-principles fastener, preloaded joint, & snap-fit mechanics (`QuestionSpec::Fixing`): Motosh `T_min` / `T_max` / `T_rec`, VDI 2230 axial gapping & friction slip capacities, 4 open-standard benchmarks (FED-STD-H28, NASA-STD-5020B, NIST/SEMATECH 8.1.6.2, NASA-HDBK-7005), VDI 2251 snap-fit forces, and optional 2-parameter Weibull coupon regression (`samples`).","inputSchema":{"type":"object","properties":{"input":{"type":"object"},"fixing_kind":{"type":"string","enum":["self_tapping_screw","hex_head_screw","hex_cap_bolt","washer","hex_nut","nyloc_nut","hook_clip_box"]},"nominal_d_mm":{"type":"number"},"pitch_mm":{"type":"number"},"engagement_length_mm":{"type":"number"},"boss_od_mm":{"type":"number"},"substrate_material":{"type":"string"},"fastener_material":{"type":"string"},"vibration_g":{"type":"number"},"shock_g":{"type":"number"},"payload_mass_kg":{"type":"number"},"num_fixings":{"type":"integer"},"delta_temp_c":{"type":"number"},"service_hours":{"type":"number"},"target_failure_prob":{"type":"number"},"mu_thread":{"type":"number"},"mu_head":{"type":"number"},"mu_joint":{"type":"number"},"include_washer":{"type":"boolean"},"associated_nut":{"type":"string","enum":["none","hex_nut","nyloc_nut"]},"samples":{"type":"array","items":{"type":"object"}},"target_pf":{"type":"number"}}}},
 {"name":"apply_clinching","description":"Stamp a parametric 3D S-Lock sheet-metal clinched joint onto `host_id` (or materialize a standalone overlapping lap coupon when `insert_joint: true`), or dial in bottom coin thickness `X` (`dial_optimal_x: true` solves Lee–Kim / Breda `X*`), peel/shear `load_angle_deg`, `j2_plasticity` (`solve plasticity=j2`), and coin-thickness scatter `bottom_x_std_mm` via `DocCommand::ApplyClinching`.","inputSchema":{"type":"object","properties":{"request":{"type":"object"},"insert_joint":{"type":"boolean"},"host_id":{"type":"string"},"at":{"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3},"id_prefix":{"type":"string"},"material":{"type":"string"},"dial_optimal_x":{"type":"boolean"},"bottom_thickness_x_mm":{"type":"number"},"t1_mm":{"type":"number"},"t2_mm":{"type":"number"},"punch_radius_mm":{"type":"number"},"clearance_mm":{"type":"number"},"punch_fillet_mm":{"type":"number"},"friction_mu":{"type":"number"},"load_angle_deg":{"type":"number"},"service_load_n":{"type":"number"},"j2_plasticity":{"type":"boolean"},"bottom_x_std_mm":{"type":"number"}}}},
 {"name":"evaluate_clinching","description":"Evaluate sheet-metal clinching (Lee–Kim 2010 / Breda–Avitzur 2018 / Varis–Mucha / Neuber–Hencky J2) mechanics (`QuestionSpec::Clinching`): Breda–Avitzur forming force `F_punch(X)`, isochoric neck `t_n(X)` & post-springback undercut `t_u^eff(X)`, 1D vs 3D nonlinear capacities, 51-point hat-curve process window, and optimal coin thickness `X*`. Omit `spec` to extract parameters directly from the open `.fsm` document.","inputSchema":{"type":"object","properties":{"spec":{"type":"object"},"t1_mm":{"type":"number"},"t2_mm":{"type":"number"},"punch_radius_mm":{"type":"number"},"clearance_mm":{"type":"number"},"punch_fillet_mm":{"type":"number"},"bottom_thickness_x_mm":{"type":"number"},"youngs_modulus_mpa":{"type":"number"},"yield_strength_mpa":{"type":"number"},"uts_mpa":{"type":"number"},"hollomon_k_mpa":{"type":"number"},"hardening_exponent_n":{"type":"number"},"friction_mu":{"type":"number"},"load_angle_deg":{"type":"number"},"service_load_n":{"type":"number"}}}},
 {"name":"solve_sketch","description":"Solve a 2D parametric sketch (`points`, `segments`, `circles`, 12 geometric + 6 dimensional `constraints`, or high-level `macros`: `rect`, `center_rect`, `circle`, `slot`, `polygon`, `bolt_circle`, `fillet_corner`) using damped Levenberg-Marquardt + homotopy continuation and column-pivoted QR rank analysis. Returns solved `(x, y, bulge)` outer/hole profiles, exact `dof`, per-point freedom, and redundant/conflicting constraint diagnostics.","inputSchema":{"type":"object","properties":{"id":{"type":"string"},"preset":{"type":"string","enum":["flanged_mounting_bracket","turned_aerospace_spool","slotted_adjustment_link","bolt_flange_plate"]},"sketch":{"type":"object"},"points":{"type":"array","items":{"type":"object"}},"segments":{"type":"array","items":{"type":"object"}},"circles":{"type":"array","items":{"type":"object"}},"constraints":{"type":"array","items":{"type":"object"}},"macros":{"type":"array","items":{"type":"object"}},"lets":{"type":"object"}}}},
 {"name":"upsert_sketch","description":"Create or update a persistent 2D parametric sketch in the open `.fsm` document (`doc.sketches`), solve its constraints against current `let` variables, and re-synchronize any bound `sketchfeature` 3D operations.","inputSchema":{"type":"object","properties":{"sketch":{"type":"object"},"id":{"type":"string"},"plane":{"type":"object"},"points":{"type":"array","items":{"type":"object"}},"segments":{"type":"array","items":{"type":"object"}},"circles":{"type":"array","items":{"type":"object"}},"constraints":{"type":"array","items":{"type":"object"}},"macros":{"type":"array","items":{"type":"object"}}}}},
 {"name":"apply_sketch_feature","description":"Solve a 2D parametric sketch on a world plane (`xy`, `xz`, `yz`) or attached directly to a 3D shape's face (`on: \"<shape_id>.<face>\"`), persist both `sketch` and `sketchfeature` in the `.fsm` document, and compile/update the 3D feature (`boss_extrude`, `pocket_cut`, `revolve_boss`, or `revolve_cut`).","inputSchema":{"type":"object","required":["feature_id","operation"],"properties":{"feature_id":{"type":"string"},"sketch_id":{"type":"string"},"associate_with_host":{"type":"boolean"},"preset":{"type":"string","enum":["flanged_mounting_bracket","turned_aerospace_spool","slotted_adjustment_link","bolt_flange_plate"]},"on":{"type":"string"},"sketch":{"type":"object"},"operation":{"type":"object","required":["kind"],"properties":{"kind":{"type":"string","enum":["boss_extrude","pocket_cut","revolve_boss","revolve_cut"]},"height":{"type":"number"},"depth":{"type":"number"},"through_all":{"type":"boolean"},"angle_deg":{"type":"number"},"blend":{"type":"number"},"symmetric":{"type":"boolean"}}},"lets":{"type":"object"}}}},
 {"name":"apply_doc_command","description":"Apply a typed `DocCommand` (`set_material`, `upsert_custom_material`, `set_let`, `delete_let`, `upsert_node`, `delete_entity`, `upsert_region`, `upsert_support`, `upsert_contact`, `upsert_load`, `upsert_temperature`, `upsert_convection`, `upsert_heat_flux`, `set_fill`, `set_hx`, `set_solve`, `upsert_sketch`, `delete_sketch`, `apply_sketch_feature`, `set_system_block`, `upsert_assert`, `delete_assert`, `upsert_uncertainty`, `delete_uncertainty`, `upsert_observe`, `delete_observe`, `insert_fixing`, `reconfigure_fixing`, `apply_clinching`) via the shared authoritative reducer.","inputSchema":{"type":"object","required":["cmd"],"properties":{"cmd":{"type":"string"}}}},
 {"name":"delete_entity","description":"Delete a shape, sketch, region, support, contact, load, temperature, convection, heatflux, or `hx` by `id`.","inputSchema":{"type":"object","required":["id"],"properties":{"id":{"type":"string"}}}},
 {"name":"add_region","description":"Add a named region (union of shape-face selectors).","inputSchema":{"type":"object","required":["selectors"],"properties":{"id":{"type":"string"},"selectors":{"type":"array","items":{"type":"object","required":["shape","face"],"properties":{"shape":{"type":"string"},"face":{"type":"string"},"patch":{"type":"integer"}}}}}}},
 {"name":"add_support","description":"Fix displacement components on a region.","inputSchema":{"type":"object","required":["region","fixed"],"properties":{"id":{"type":"string"},"region":{"type":"string"},"fixed":{"type":"array","items":{"type":"boolean"},"minItems":3,"maxItems":3}}}},
 {"name":"add_contact","description":"Add or update a 3D unilateral Signorini–Winkler compression-only contact / foundation boundary condition (`u · n - gap <= 0, p_n >= 0`) on `region` (`normal` defaults to outward facet normal; `k` in MPa/mm, default 10000; `gap` clearance/interference in mm, default 0; optional `case`).","inputSchema":{"type":"object","required":["region"],"properties":{"id":{"type":"string"},"region":{"type":"string"},"normal":{"type":["array","null"],"items":{"type":"number"},"minItems":3,"maxItems":3},"k":{"type":"number"},"gap":{"type":"number"},"case":{"type":"string"}}}},
 {"name":"add_load","description":"Apply a load (force/pressure/preload/distributed, including spatially varying `pressure_fn` f(x,y,z,r)) on a region for a load case.","inputSchema":{"type":"object","required":["region"],"properties":{"id":{"type":"string"},"region":{"type":"string"},"case":{"type":"string"},"kind":{"type":"object"},"force":{"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3},"pressure":{"type":"number"},"pressure_fn":{"type":"string"},"preload":{"type":"number"},"axis":{"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3}}}},
 {"name":"add_temperature","description":"Apply a fixed or spatially varying (`temp_fn` f(x,y,z,r)) boundary temperature on a region for a thermal case.","inputSchema":{"type":"object","required":["region"],"properties":{"id":{"type":"string"},"region":{"type":"string"},"celsius":{"type":"number"},"temp_fn":{"type":"string"},"case":{"type":"string"}}}},
 {"name":"add_convection","description":"Apply a Robin convective boundary condition (`h` in 1/mm = `(h_SI / k_solid) * 1e-3`, `t_inf` in °C, with optional world-space `h_fn` and `tinf_fn` f(x,y,z,r)) on a region for a thermal case.","inputSchema":{"type":"object","required":["region"],"properties":{"id":{"type":"string"},"region":{"type":"string"},"h":{"type":"number"},"h_fn":{"type":"string"},"t_inf":{"type":"number"},"tinf":{"type":"number"},"tinf_fn":{"type":"string"},"case":{"type":"string"}}}},
 {"name":"add_heatflux","description":"Apply a Neumann heat-flux boundary condition (`q` in K/mm, or world-space `q_fn` f(x,y,z,r)) on a region for a thermal case.","inputSchema":{"type":"object","required":["region"],"properties":{"id":{"type":"string"},"region":{"type":"string"},"q":{"type":"number"},"q_fn":{"type":"string"},"case":{"type":"string"}}}},
 {"name":"set_material","description":"Assign a material label to a specific shape `node`, or omit `node` to set the document's default material.","inputSchema":{"type":"object","required":["material"],"properties":{"node":{"type":"string"},"material":{"type":"string"}}}},
 {"name":"list_materials","description":"Discover built-in engineering materials, extended fastener/aerospace materials, and document `custommaterial` definitions with elastic, thermal, plasticity, and Weibull properties. Supports optional `query` substring and `role` (`structural`|`fluid`) filters.","inputSchema":{"type":"object","properties":{"query":{"type":"string"},"role":{"type":"string","enum":["structural","fluid"]},"include_extended":{"type":"boolean"}}}},
 {"name":"list_fixing_catalog","description":"Discover built-in fastener/washer/nut/snap-fit families (`FixingKind`), metric size tables (`M2.5`–`M8` pilot/clearance/head/boss dimensions), placement modes, nut options, and fastener hardware material properties.","inputSchema":{"type":"object","properties":{"size":{"type":"string"},"kind":{"type":"string"}}}},
 {"name":"evaluate_hertz_contact","description":"Evaluate closed-form Hertzian elastic contact stress (`p0_mpa`, `p0_wedge_mpa`, `p_mean_mpa`), subsurface Tresca shear (`tau_max_mpa`, `z_tau_max_mm`), contact width/radius, elastic indentation (`indentation_mm`), linearized normal contact stiffness (`normal_stiffness_n_per_mm`), and yield/brinelling safety factors for point (sphere-on-flat/sphere/socket) or line (cylinder-on-flat/socket-rim) contacts. Accepts catalog material IDs and/or inline `(e, nu, yield)` properties, direct `r_mm` or `(r1_mm, r2_mm)` (negative `r2_mm` = concave socket), and optional `persist_to_doc: true`.","inputSchema":{"type":"object","required":["force_n"],"properties":{"mode":{"type":"string","enum":["point","line"]},"target_material":{"type":"string"},"indenter_material":{"type":"string"},"e_target_mpa":{"type":"number"},"nu_target":{"type":"number"},"yield_target_mpa":{"type":"number"},"e_indenter_mpa":{"type":"number"},"nu_indenter":{"type":"number"},"r_mm":{"type":"number"},"r1_mm":{"type":"number"},"r2_mm":{"type":"number"},"length_mm":{"type":"number"},"hole_r_mm":{"type":"number"},"force_n":{"type":"number"},"wedge":{"type":"number"},"persist_to_doc":{"type":"boolean"},"id":{"type":"string"},"case":{"type":"string"}}}},
 {"name":"upsert_custom_material","description":"Define or update a typed `custommaterial` in the open document, including thermal conductivity `k` (`W/(m·K)`), specific heat capacity `cp` (`J/(kg·K)`), Hollomon plasticity (`hardening_n`, `hardening_k`), brittle Weibull modulus (`weibull_m`), and `role` (`\"structural\"` or `\"fluid\"`).","inputSchema":{"type":"object","required":["id","e","nu","density"],"properties":{"id":{"type":"string"},"name":{"type":"string"},"e":{"type":"number"},"nu":{"type":"number"},"yield_strength":{"type":"number"},"yield":{"type":"number"},"density":{"type":"number"},"min_wall":{"type":"number"},"alpha":{"type":"number"},"k":{"type":"number"},"cp":{"type":"number"},"yield_z":{"type":"number"},"shear_z":{"type":"number"},"hardening_n":{"type":"number"},"hardening_k":{"type":"number"},"weibull_m":{"type":"number"},"role":{"type":"string","enum":["structural","fluid"]},"source":{"type":"string"}}}},
 {"name":"upsert_system_block","description":"Author, update, or clear (`clear: true`) a general-purpose declarative 0D (`nodes=1`) or 1D (`nodes>=2`) coupled multi-physics `system <id> { ... }` block in the active `.fsm` document (arbitrary algebraic/ODE/PDE residuals with Dual-AD, Sparse Adjoint sensitivities, FOSM `p10/p50/p90` UQ, 3D SDF `sections`, and 3D CAD/BC `bindings`). Optionally pass `extract_3d_lets` (`true` or array of `mass_g|compliance|max_displacement|max_vm_elem|max_temp|mode_1_hz`) to inject live 3D FEA scalar surrogates (`fea_*`) into `doc.lets` before compiling, and `solve_now: true` to solve immediately.","inputSchema":{"type":"object","properties":{"clear":{"type":"boolean"},"system":{"type":"object"},"id":{"type":"string"},"title":{"type":"string"},"sector":{"type":"string"},"nodes":{"type":"integer"},"span":{"type":"array","items":{"type":"number"},"minItems":2,"maxItems":2},"axis":{"type":"string","enum":["x","y","z","r"]},"designs":{"type":"array","items":{"type":"object"}},"epistemics":{"type":"array","items":{"type":"object"}},"sections":{"type":"array","items":{"type":"object"}},"states":{"type":"array","items":{"type":"object"}},"aux":{"type":"array","items":{"type":"object"}},"residuals":{"type":"array","items":{"type":"object"}},"objectives":{"type":"array","items":{"type":"object"}},"audits":{"type":"array","items":{"type":"object"}},"bindings":{"type":"array","items":{"type":"object"}},"scenarios":{"type":"array","items":{"type":"object"}},"extract_3d_lets":{"type":["boolean","array"]},"dofs":{"type":"integer"},"h":{"type":"number"},"solve_now":{"type":"boolean"},"sync_cad":{"type":"boolean"}}}},
 {"name":"set_let","description":"Set a named `let` variable (or dotted parameter address) and re-evaluate dependent expressions.","inputSchema":{"type":"object","required":["name","value"],"properties":{"name":{"type":"string"},"value":{"type":"number"}}}},
 {"name":"set_fill","description":"Configure or update the document's TPMS lattice fill (including `morph`, `cell_min`, `skin_max`, `erode`, and `rotate`), or clear it (`clear: true`).","inputSchema":{"type":"object","properties":{"clear":{"type":"boolean"},"family":{"type":"string","enum":["gyroid","primitive","diamond"]},"morph":{"type":["string","null"],"enum":["gyroid","primitive","diamond",null]},"mode":{"type":"string","enum":["sheet","network"]},"cell":{"type":"number"},"cell_min":{"type":["number","null"]},"skin":{"type":"number"},"skin_max":{"type":["number","null"]},"erode":{"type":["number","null"]},"rho_min":{"type":"number"},"rho_max":{"type":"number"},"curve":{"type":"number"},"min_wall":{"type":"number"},"protect":{"type":"array","items":{"type":"string"}},"margin":{"type":"number"},"case":{"type":["string","null"]},"rotate":{"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3}}}},
 {"name":"set_hx","description":"Configure, update, or clear (`clear: true`) the document's 3D P2 Darcy–Forchheimer porous-media flow & two-stream graded-TPMS conjugate heat-exchanger (`hx`) specification (`inlet`, `outlet`, `mdot`, `tin`, `fluid`, `arrangement`, `cold_mdot`, `cold_tin`, `cold_fluid`, `pout_kpa`).","inputSchema":{"type":"object","properties":{"clear":{"type":"boolean"},"inlet":{"type":"string"},"outlet":{"type":"string"},"mdot":{"type":"number"},"tin":{"type":"number"},"fluid":{"type":"string","enum":["water","air","glycol50","he_2mpa"]},"arrangement":{"type":"string","enum":["counterflow","parallel","crossflow","isothermal_wall"]},"cold_mdot":{"type":["number","null"]},"cold_tin":{"type":"number"},"cold_fluid":{"type":["string","null"],"enum":["water","air","glycol50","he_2mpa",null]},"pout_kpa":{"type":"number"},"pout":{"type":"number"}}}},
 {"name":"set_build","description":"Set or clear the additive build orientation `solve build=(theta_deg, phi_deg)`, target element `size`, constitutive `plasticity` (`\"linear\"` or `\"j2\"`) / `hardening_n`, reference temperature `t_ref`, and transient thermo-elastic settings (`t_end`, `steps`, `t_init`).","inputSchema":{"type":"object","properties":{"clear":{"type":"boolean"},"angles":{"type":"array","items":{"type":"number"},"minItems":2,"maxItems":2},"theta":{"type":"number"},"phi":{"type":"number"},"size":{"type":["number","null"]},"plasticity":{"type":["string","null"],"enum":["linear","j2",null]},"hardening_n":{"type":["number","null"]},"t_ref":{"type":["number","null"]},"t_end":{"type":["number","null"]},"steps":{"type":["integer","null"]},"t_init":{"type":["number","null"]}}}},
 {"name":"upsert_assert","description":"Create or update an executable engineering contract (`assert` statement) in the open `.fsm` document (`metric` such as `max_vm_elem`, `p90.max_vm_elem`, `max_displacement`, `compliance`, `max_temp`, `p90.max_temp`, `peak_transient_vm`, `t_at_peak_vm`, `final_max_temp`, `final_min_temp`, `steady_limit_vm_elem`, `min_safety_factor`, `p10.min_safety_factor`, `mass_g`, `max_layer_peel`, `p90.max_layer_peel`, `overhang_fraction`, `overhang_pct`, `max_overhang_deg`, `mode_1`, `p10.mode_1`, `graded.yield_utilization`, `p90.graded.yield_utilization`, `graded.buckling_utilization`, `graded.max_layer_peel`, `graded_mass_g`, `mass_saved_pct`; `target` such as `\"<= 150\"`, `\">= 1.5\"`, or numeric value with `tolerance`).","inputSchema":{"type":"object","required":["metric","target"],"properties":{"index":{"type":"integer"},"label":{"type":"string"},"metric":{"type":"string"},"target":{"type":["string","number"]},"tolerance":{"type":"string"},"tol":{"type":"string"},"unit":{"type":"string"}}}},
 {"name":"delete_assert","description":"Delete an executable `assert` engineering contract from the open `.fsm` document by `index` or `label`.","inputSchema":{"type":"object","properties":{"index":{"type":"integer"},"label":{"type":"string"}}}},
 {"name":"upsert_uncertainty","description":"Create or update an epistemic / manufacturing parameter uncertainty (`uncertainty` statement) in the open `.fsm` document (`param` such as a `let` name, `pull.force.1`, `ss316l.e`, `ss316l.yield`, `fill.rho_min`, `solve.build.0`, or `system` `epistemic`, with `std` and/or relative `cv`).","inputSchema":{"type":"object","required":["param"],"properties":{"index":{"type":"integer"},"label":{"type":"string"},"param":{"type":"string"},"std":{"type":"number"},"sigma":{"type":"number"},"cv":{"type":"number"},"unit":{"type":"string"}}}},
 {"name":"delete_uncertainty","description":"Delete an `uncertainty` declaration from the open `.fsm` document by `index`, `label`, or `param`.","inputSchema":{"type":"object","properties":{"index":{"type":"integer"},"label":{"type":"string"},"param":{"type":"string"}}}},
 {"name":"upsert_observe","description":"Create or update an empirical bench / test-stand sensor observation (`observe` statement) in the open `.fsm` document (`metric` such as `max_temp`, `max_displacement`, `max_vm_elem`, `mode_1`, `graded.deflection`, or `sys.<obj>`, with `measured` reading and 1-sigma sensor noise `std`).","inputSchema":{"type":"object","required":["metric","measured","std"],"properties":{"index":{"type":"integer"},"label":{"type":"string"},"metric":{"type":"string"},"measured":{"type":"number"},"value":{"type":"number"},"std":{"type":"number"},"sigma":{"type":"number"},"unit":{"type":"string"}}}},
 {"name":"delete_observe","description":"Delete an `observe` bench reading from the open `.fsm` document by `index`, `label`, or `metric`.","inputSchema":{"type":"object","properties":{"index":{"type":"integer"},"label":{"type":"string"},"metric":{"type":"string"}}}},
 {"name":"doc_text","description":"The open document as .fsm text (a print of the current model, edits included).","inputSchema":{"type":"object","additionalProperties":false}},
 {"name":"solve","description":"Run the API question (solve/ladder/modes/sweep/overhang/verify/sensitivity/uq/calibrate/optimise/fixing/clinching/transient) on the session's document; returns the same JSON envelope the `fieldsmith api` verb writes.","inputSchema":{"type":"object","required":["kind"],"properties":{"kind":{"type":"string","enum":["solve","ladder","modes","sweep","overhang","verify","sensitivity","uq","calibrate","optimise","fixing","clinching","transient"]},"dofs":{"type":"integer"},"h":{"type":"number"},"t_end":{"type":"number"},"steps":{"type":"integer"},"t_init":{"type":"number"},"n":{"type":"integer"},"rungs":{"type":"array","items":{"type":"integer"}},"tolerance":{"type":"string"},"budget":{"type":"string"},"param":{"type":"string"},"params":{"type":"array","items":{"type":"string"}},"uncertainties":{"type":"array","items":{"type":"object"}},"observations":{"type":"array","items":{"type":"object"}},"priors":{"type":"array","items":{"type":"object"}},"metrics":{"type":"array","items":{"type":"string"}},"input":{"type":"object"},"spec":{"type":"object"},"samples":{"type":"array","items":{"type":"object"}},"target_pf":{"type":"number"},"values":{"type":"array","items":{"type":"number"}},"objective":{"type":"string","enum":["mass_g","compliance","max_vm_elem","max_displacement","max_temp","max_mode_1_hz","max_layer_peel","overhang_fraction"]},"bounds":{"type":"object","additionalProperties":{"type":"array","items":{"type":"number"},"minItems":2,"maxItems":2}},"max_iters":{"type":"integer"},"build":{"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3},"threshold_deg":{"type":"number"},"equilibrate":{"type":"boolean"}}}},
 {"name":"transient_solve","description":"Run 3D P2 transient thermo-elastic conduction (`BDF2`, `ρ c_p ∂T/∂t = ∇·(k ∇T)`) and batched multi-RHS Duhamel–Neumann thermal-shock stress (`QuestionSpec::Transient`) on the open `.fsm` document; returns `apiv: 2` envelope with `transient.cases` (`peak_vm_elem`, `t_at_peak_vm_s`, `steady_limit_vm_elem`, `shock_amplification`, and `timeline`).","inputSchema":{"type":"object","properties":{"t_end":{"type":"number"},"steps":{"type":"integer"},"t_init":{"type":"number"},"dofs":{"type":"integer"},"h":{"type":"number"}}}},
 {"name":"verify","description":"Evaluate all `assert` / `@assert:` engineering contracts (including `p90.<metric>` and `p10.<metric>` epistemic quantile contracts) on the open `.fsm` document; returns the `apiv: 2` envelope with `status: \"ok\"` when all pass or `status: \"refusal\"` when any contract fails.","inputSchema":{"type":"object","properties":{"dofs":{"type":"integer"},"h":{"type":"number"}}}},
 {"name":"sensitivity","description":"Compute 3D P2 parameter sensitivities (`dC/dp`, `dm/dp`, `du_max/dp`, `dsigma_vM/dp`, `dT_max/dp`, `df_n/dp`, additive `d_max_layer_peel`, `d_overhang_fraction`, `d_max_overhang_deg`, plus graded TPMS lattice `dU_yield/dp`, `dU_buckling/dp`, and `d_solid_mass_g`) across `params` (or all non-derived `let`, `system`, `fill.*` grading, and `solve.build.0` / `solve.build.1` build-orientation variables in the open `.fsm` document) using mechanical, staggered thermo-elastic, and two-pass homogenised TPMS discrete adjoints plus `O(0)`-extra-solve Rayleigh-quotient modal and build-orientation differentiation (`O(1)` solves in parameter count `k`).","inputSchema":{"type":"object","properties":{"params":{"type":"array","items":{"type":"string"}},"dofs":{"type":"integer"},"h":{"type":"number"}}}},
 {"name":"uq","description":"Run `O(1)`-solve 3D continuum epistemic uncertainty quantification (`QuestionSpec::Uq`): propagates `uncertainties` (or all `uncertainty` statements + `system` `epistemic` closures in the open `.fsm` document) across `metrics` via discrete 3D adjoint sensitivities, returning `p10`, `p50`, `p90`, `std_dev`, and ranked `variance_share` contributors.","inputSchema":{"type":"object","properties":{"uncertainties":{"type":"array","items":{"type":"object"}},"metrics":{"type":"array","items":{"type":"string"}},"dofs":{"type":"integer"},"h":{"type":"number"}}}},
 {"name":"calibrate","description":"Run adjoint Gauss–Newton / Levenberg–Marquardt Bayesian Maximum-A-Posteriori (MAP) inverse calibration (`QuestionSpec::Calibrate`): fuses empirical bench readings (`observations` or `doc.observations`) with Gaussian parameter priors (`priors` or `doc.uncertainties` + `system` `epistemic` closures) in `O(1)` 3D discrete adjoint solves per iteration, computes the Laplace posterior covariance (`posterior_sigma`, `posterior_correlation`, `sigma_reduction_pct`, `reduced_chi2`), and updates the open `.fsm` session document with calibrated parameter means and narrowed posterior standard deviations when `apply` is true (default).","inputSchema":{"type":"object","properties":{"params":{"type":"array","items":{"type":"string"}},"observations":{"type":"array","items":{"type":"object"}},"priors":{"type":"array","items":{"type":"object"}},"bounds":{"type":"object","additionalProperties":{"type":"array","items":{"type":"number"},"minItems":2,"maxItems":2}},"max_iters":{"type":"integer"},"dofs":{"type":"integer"},"h":{"type":"number"},"apply":{"type":"boolean"}}}},
 {"name":"optimise","description":"Contract-constrained 3D continuum, additive build-orientation (`solve.build.0`, `solve.build.1`), graded TPMS lattice (`fill.*`), & coupled 0D/1D+3D parameter optimiser: minimises `objective` (`mass_g` default, `compliance`, `max_vm_elem`, `max_displacement`, `max_temp`, `max_layer_peel`, `overhang_fraction`) or maximises fundamental natural frequency (`max_mode_1_hz`) across `params` (or all non-load `let`, `system` design, `solve.build.*`, and `fill.*` grading variables) subject to every `.fsm` `assert` contract (including epistemic quantile contracts `p90.<metric>` / `p10.<metric>`, `max_layer_peel`, `graded.max_layer_peel`, `overhang_fraction`, `overhang_pct`, `max_overhang_deg`, `graded.yield_utilization`, `graded.buckling_utilization`, `mass_saved_pct`, `mode_k`, and `mode_split_12_pct`) using `O(1)` discrete adjoints (`trust_region_sqp_adjoint`). Updates the open session document when `apply` is true (default).","inputSchema":{"type":"object","properties":{"objective":{"type":"string","enum":["mass_g","compliance","max_vm_elem","max_displacement","max_temp","max_mode_1_hz","max_layer_peel","overhang_fraction"]},"params":{"type":"array","items":{"type":"string"}},"bounds":{"type":"object","additionalProperties":{"type":"array","items":{"type":"number"},"minItems":2,"maxItems":2}},"max_iters":{"type":"integer"},"dofs":{"type":"integer"},"h":{"type":"number"},"apply":{"type":"boolean"}}}},
 {"name":"analyze_sdf_channel","description":"Extract 2D flow cross-sections (`A(s)`, wetted perimeter `P_w(s)`, hydraulic diameter `D_h(s)`) or graded-TPMS porous core properties (`passage_mode: \"porous_fill\"` -> `A_core(s)`, `fill_rho`, `K(s)`, `beta(s)`, `a_wet(s)`) directly from the open `.fsm` SDF along `axis` (`x|y|z|r`; `r` = radial annular passage about the z axis), march 1D Darcy-Weisbach / Darcy-Forchheimer + Gnielinski / TPMS convective heat transfer, optionally bind `Convection` / `Pressure` BCs onto `bind_region`, and when `fixed_point: true` iterate 3D P2 steady conduction (+ optional thermo-elastic/pressure clearance feedback) <-> 1D channel with Aitken Δ² relaxation until wall-temperature convergence.","inputSchema":{"type":"object","properties":{"axis":{"type":"string","enum":["x","y","z","r"]},"passage_mode":{"type":"string","enum":["auto","interior_void","solid_core","porous_fill"]},"node_id":{"type":"string"},"stations":{"type":"integer"},"span_mm":{"type":"array","items":{"type":"number"},"minItems":2,"maxItems":2},"slice_h_mm":{"type":"number"},"mass_flow_kg_s":{"type":"number"},"density_kg_m3":{"type":"number"},"viscosity_pa_s":{"type":"number"},"conductivity_w_m_k":{"type":"number"},"cp_j_kg_k":{"type":"number"},"roughness_mm":{"type":"number"},"inlet_pressure_mpa":{"type":"number"},"inlet_temp_c":{"type":"number"},"wall_temp_c":{"type":"number"},"bind_region":{"type":"string"},"thermal_case":{"type":"string"},"pressure_case":{"type":"string"},"fixed_point":{"type":"boolean"},"tol_c":{"type":"number"},"max_iters":{"type":"integer"},"compliance_feedback":{"type":"boolean"},"dofs":{"type":"integer"},"h":{"type":"number"},"persist_channel":{"type":"boolean"}}}},
 {"name":"export","description":"Mesh or slice-stack the session document (facts, and artifact bytes base64 when stl/mf are requested; pass `slices: true` for 2D `<s:slicestack>` export).","inputSchema":{"type":"object","properties":{"h":{"type":"number"},"layer_h":{"type":"number"},"slices":{"type":"boolean"},"adaptive":{"type":"boolean"},"solid_only":{"type":"boolean"},"stl":{"type":"boolean"},"mf":{"type":"boolean"}}}},
 {"name":"list_coupled_systems","description":"List all available CoupledEngineeringSystem models, including any user-authored declarative `system <id> { ... }` block in the open `.fsm` document plus built-in reference packs.","inputSchema":{"type":"object","additionalProperties":false}},
 {"name":"solve_coupled_system","description":"Solve a CoupledEngineeringSystem (defaults to the open `.fsm` document's declarative `system` block when present) at `design_p` and `epistemic_theta` via monolithic Newton + Dual-AD + Sparse Adjoint `dΦ/dp` + FOSM `p10/p50/p90` UQ, optionally refreshing 3D FEA surrogate `fea_*` lets (`extract_3d_lets`), and project bound 0D/1D profiles onto the 3D `.fsm` session document (`sync_cad: true`).","inputSchema":{"type":"object","properties":{"system_id":{"type":"string"},"design_p":{"type":"array","items":{"type":"number"}},"epistemic_theta":{"type":"array","items":{"type":"number"}},"extract_3d_lets":{"type":["boolean","array"]},"dofs":{"type":"integer"},"h":{"type":"number"},"sync_cad":{"type":"boolean"}}}},
 {"name":"optimise_coupled_system","description":"Take `steps` (default 1) Sparse Adjoint `-dΦ/dp` design optimisation steps on a CoupledEngineeringSystem (including user-authored declarative `.fsm` `system` blocks) and project updated parameters and `lerp(...)` BCs onto the 3D `.fsm` session document.","inputSchema":{"type":"object","properties":{"system_id":{"type":"string"},"design_p":{"type":"array","items":{"type":"number"}},"epistemic_theta":{"type":"array","items":{"type":"number"}},"steps":{"type":"integer"},"sync_cad":{"type":"boolean"}}}},
 {"name":"solve_drone_antenna","description":"Solve the 4-inch DeadCat CFRP Drone + Gemini Dual-Band (`900 MHz` + `2.4 GHz` ELRS) Antenna VNA frequency sweep (`S11`, `S21`, `VSWR`, 50 Ω Smith Chart `Gamma(f)`, radiation efficiency `eta_rad`, CFRP eddy-current loss) and 3D radiation lobes (`G(theta, phi)`), and sync the 3D `.fsm` drone assembly.","inputSchema":{"type":"object","properties":{"preset":{"type":"string","enum":["optimised_default","unoptimised_tucked"]},"topology":{"type":"string","enum":["rear_tpu_v_dipole_pod","conformal_arm_folded_fpc","split_front_rear_orthogonal"]},"cfrp_standoff_mm":{"type":"number"},"low_band_arm_length_mm":{"type":"number"},"high_band_arm_length_mm":{"type":"number"},"diversity_skew_deg":{"type":"number"},"elevation_above_plate_mm":{"type":"number"},"dielectric_pod_wall_mm":{"type":"number"},"pod_eps_r":{"type":"number"},"pod_loss_tan":{"type":"number"},"cfrp_conductivity_s_per_m":{"type":"number"},"match_series_nh":{"type":"number"},"match_shunt_pf":{"type":"number"},"sync_cad":{"type":"boolean"}}}},
 {"name":"optimise_drone_antenna","description":"Optimise the 4-inch DeadCat CFRP Drone + Gemini Dual-Band (`900 MHz` + `2.4 GHz`) Antenna geometry (`cfrp_standoff_mm`, `elevation_above_plate_mm`, `low_band_arm_length_mm`, `high_band_arm_length_mm`, `diversity_skew_deg`, `dielectric_pod_wall_mm`) and L-network impedance match (`match_series_nh`, `match_shunt_pf`), returning initial vs. optimised VNA/Smith/Lobe reports and syncing the 3D `.fsm` drone assembly.","inputSchema":{"type":"object","properties":{"preset":{"type":"string","enum":["unoptimised_tucked","optimised_default"]},"topology":{"type":"string","enum":["rear_tpu_v_dipole_pod","conformal_arm_folded_fpc","split_front_rear_orthogonal"]},"cfrp_standoff_mm":{"type":"number"},"low_band_arm_length_mm":{"type":"number"},"high_band_arm_length_mm":{"type":"number"},"diversity_skew_deg":{"type":"number"},"elevation_above_plate_mm":{"type":"number"},"dielectric_pod_wall_mm":{"type":"number"},"iterations":{"type":"integer"},"sync_cad":{"type":"boolean"}}}},
 {"name":"solve_rf_antenna","description":"General-purpose RF antenna solver across arbitrary frequency bands (HF/VHF/UHF/ISM/microwave) and canonical topologies (`dipole`, `monopole`, `patch`, `helical`, `inverted_f`) with optional finite ground plane, conductive enclosure/CFRP eddy-current detuning, dielectric radome loading, inline lumped matching network, `auto_match: true`, and optional `.s1p` Touchstone export (`include_touchstone: true`).","inputSchema":{"type":"object","required":["freq_center_mhz"],"properties":{"topology":{"type":"string","enum":["dipole","monopole","patch","helical","inverted_f"]},"freq_center_mhz":{"type":"number"},"freq_start_mhz":{"type":"number"},"freq_stop_mhz":{"type":"number"},"points":{"type":"integer"},"z0_ohm":{"type":"number"},"length_mm":{"type":"number"},"width_mm":{"type":"number"},"wire_radius_mm":{"type":"number"},"conductor_sigma_s_per_m":{"type":"number"},"ground_plane_radius_mm":{"type":"number"},"substrate_eps_r":{"type":"number"},"substrate_h_mm":{"type":"number"},"substrate_tan_d":{"type":"number"},"feed_inset_mm":{"type":"number"},"helix_diameter_mm":{"type":"number"},"helix_turns":{"type":"number"},"helix_pitch_mm":{"type":"number"},"ifa_height_mm":{"type":"number"},"ifa_tap_mm":{"type":"number"},"environment":{"type":"object","properties":{"enclosure_standoff_mm":{"type":"number"},"enclosure_conductivity_s_per_m":{"type":"number"},"radome_thickness_mm":{"type":"number"},"radome_eps_r":{"type":"number"},"radome_tan_d":{"type":"number"}}},"match_network":{"type":"array","items":{"type":"object"}},"include_touchstone":{"type":"boolean"},"auto_match":{"type":"boolean"}}}},
 {"name":"match_rf_impedance","description":"Synthesize closed-form L, Pi, and/or T impedance-matching networks from arbitrary complex load impedance `z_load_ohm: [R_L, X_L]` (or `r_load_ohm` + `x_load_ohm`) to `z_source_ohm` (default `[50, 0]`) at `freq_mhz`. Reports ideal and finite-Q (`q_inductor`, `q_capacitor`) `S11`, `VSWR`, insertion loss, efficiency, E24 snapped values, `-10 dB` bandwidth, and worst-case `±tolerance_pct` component corner sensitivity.","inputSchema":{"type":"object","required":["freq_mhz"],"properties":{"freq_mhz":{"type":"number"},"z_load_ohm":{"type":"array","items":{"type":"number"},"minItems":2,"maxItems":2},"r_load_ohm":{"type":"number"},"x_load_ohm":{"type":"number"},"z_source_ohm":{"type":"array","items":{"type":"number"},"minItems":2,"maxItems":2},"r_source_ohm":{"type":"number"},"x_source_ohm":{"type":"number"},"topology":{"type":"string","enum":["auto","l","pi","t"]},"q_target":{"type":"number"},"q_inductor":{"type":"number"},"q_capacitor":{"type":"number"},"tolerance_pct":{"type":"number"}}}},
 {"name":"import_touchstone","description":"Parse Touchstone v1.1 `.s1p` (1-port) or `.s2p` (2-port) VNA measurements from inline `content` or local file `path` (`Hz|kHz|MHz|GHz`, `RI|MA|DB`), computing complex `Z_in(f)`, `VSWR`, return/insertion loss, `-10 dB` bandwidth, 2-port Rollett stability factor `K`, and optional VNA anchoring against `anchor_antenna`.","inputSchema":{"type":"object","properties":{"content":{"type":"string"},"path":{"type":"string"},"ports":{"type":"integer","enum":[1,2]},"anchor_antenna":{"type":"object"}}}},
 {"name":"export_touchstone","description":"Format and optionally save (`path`) canonical Touchstone v1.1 `.s1p` or `.s2p` files (`DB|MA|RI`) from explicit S-parameter/impedance `points` or directly from an `antenna` specification.","inputSchema":{"type":"object","properties":{"points":{"type":"array","items":{"type":"object"}},"antenna":{"type":"object"},"ports":{"type":"integer","enum":[1,2]},"z0_ohm":{"type":"number"},"format":{"type":"string","enum":["DB","MA","RI"]},"comment":{"type":"string"},"path":{"type":"string"}}}},
 {"name":"solve_machine_twin","description":"Solve the CNC Machine Twin for ANY user-defined or preset 3-axis CNC machine (`plant` structural beams/rails/screws/spindle, `tool`, `cutting` + `workpiece_material` shorthand, optional `thermal` drift, and `gcode` toolpath): computes position-dependent X/Y/Z compliance maps, structural natural frequencies/modes, 2D swept radial engagement & slot-ramp chatter utilization, climb/conventional spindle-nod classification, per-point tool deflection, pre-compensated G-code, and residual stats. Supports partial JSON overrides on `plant`, `tool`, `cutting`, and `thermal`.","inputSchema":{"type":"object","properties":{"preset":{"type":"string","enum":["duet_home_made","duet_home_made_calibrated","duet_6061_surfacing","duet_6061_finish","generic_3axis_mill","desktop_router"]},"workpiece_material":{"type":"string","enum":["al6061","al7075","steel","ss316l","ti64","brass","g10","cfrp","delrin","hardwood"]},"plant":{"type":"object","description":"Full or partial MachinePlant JSON override","properties":{"name":{"type":"string"},"envelope_mm":{"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3},"bed_plate_mm":{"type":["array","null"],"items":{"type":"number"},"minItems":3,"maxItems":3},"gantry":{"type":"object"},"rails":{"type":"object"},"screws":{"type":"object"},"spindle":{"type":"object"}}},"tool":{"type":"object","description":"Full or partial ToolModel JSON override","properties":{"diameter_mm":{"type":"number"},"stickout_mm":{"type":"number"},"e_mpa":{"type":"number"},"flutes":{"type":"integer"}}},"cutting":{"type":"object","description":"Full or partial Cutting JSON override","properties":{"kc_mpa":{"type":"number"},"ap_mm":{"type":"number"},"fz_mm":{"type":"number"},"plunge_ap_mm":{"type":"number"},"plunge_fz_mm":{"type":"number"},"rpm":{"type":"number"}}},"thermal":{"type":"object","description":"Full or partial ThermalState JSON override","properties":{"spindle_c":{"type":"number"},"gantry_c":{"type":"number"},"bed_c":{"type":"number"},"screw_c":{"type":"number"},"reference_c":{"type":"number"}}},"gcode":{"type":"string","description":"Inline toolpath G-code text"},"preset_toolpath":{"type":"string","enum":["exokey-clamp","duet-6061-surfacing","duet-6061-finish"]},"model_error_frac":{"type":"number"},"map_n":{"type":"integer"}}}},
{"name":"discover_compute_peers","description":"Discover Fieldsmith compute servers (`fieldsmith-mcp --serve`) on the local subnet, loopback, or Tailscale/WireGuard interfaces via UDP broadcast (`:18790`) and parallel `/api/health` probes. Returns discovered peers sorted by highest thread count and lowest latency.","inputSchema":{"type":"object","properties":{"ports":{"type":"array","items":{"type":"integer"}},"timeout_ms":{"type":"integer"},"extra_hosts":{"type":"array","items":{"type":"string"}},"include_subnet_sweep":{"type":"boolean"}}}},
 {"name":"connect_compute_peer","description":"Connect this Fieldsmith instance to an external Fieldsmith compute server (e.g. a workstation running `fieldsmith-mcp --serve 0.0.0.0:8080`) by URL or `\"auto\"` (highest thread count peer), syncing the current `.fsm` workspace and offloading `solve` calls.","inputSchema":{"type":"object","properties":{"url":{"type":"string"},"extra_hosts":{"type":"array","items":{"type":"string"}}}}},
 {"name":"disconnect_compute_peer","description":"Disconnect from any attached external Fieldsmith compute server and return to local execution.","inputSchema":{"type":"object","additionalProperties":false}}
]"#;
