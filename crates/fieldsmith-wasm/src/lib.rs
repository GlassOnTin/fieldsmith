//! WebAssembly bindings. Documents cross the boundary as JSON strings (the serde form of
//! [`fieldsmith_doc::Document`]); bulk numeric data crosses as typed arrays.

use fieldsmith_core::fill::{graded, Graded};
use fieldsmith_core::{analyse_full as core_analyse_full, Analysis, Provenance, Resolution};
use fieldsmith_doc::{fsm, materials, Document};
use fieldsmith_field::{expr, glsl, Expr};
use fieldsmith_mesh::adaptive::{surface_adaptive, AdaptiveOpts, Sample};
use fieldsmith_mesh::export::TriMesh;
use js_sys::{Float32Array, Float64Array, Uint16Array, Uint32Array, Uint8Array};
use serde::Serialize;
use wasm_bindgen::prelude::*;

/// Threaded build only: start the rayon pool on `n` Web Workers. JS calls
/// `await initThreadPool(n)` once after `init`; before it (and in the single-thread
/// build) rayon work runs on the calling thread.
#[cfg(all(feature = "threads", target_arch = "wasm32"))]
pub use wasm_bindgen_rayon::init_thread_pool;

/// Route Rust panics to the devtools console — wasm panics otherwise trap as a bare
/// `unreachable` with no message.
#[wasm_bindgen(start)]
fn start() {
    console_error_panic_hook::set_once();
}

fn js_err(e: impl std::fmt::Display) -> JsValue {
    JsValue::from_str(&e.to_string())
}

fn doc_from(json: &str) -> Result<Document, JsValue> {
    serde_json::from_str(json).map_err(|e| js_err(format!("invalid document: {e}")))
}

fn to_json<T: Serialize>(v: &T) -> Result<String, JsValue> {
    serde_json::to_string(v).map_err(js_err)
}

/// Parse `.fsm` text. Returns `{"ok": doc}` or `{"error": {"line", "message"}}`.
#[wasm_bindgen]
pub fn parse_fsm(text: &str) -> String {
    match fsm::parse(text) {
        Ok(d) => serde_json::json!({ "ok": d }).to_string(),
        Err(e) => {
            serde_json::json!({ "error": { "line": e.line, "message": e.message } }).to_string()
        }
    }
}

/// Print a document in canonical `.fsm` form.
#[wasm_bindgen]
pub fn print_fsm(doc_json: &str) -> Result<String, JsValue> {
    Ok(fsm::print(&doc_from(doc_json)?))
}

/// Validation problems (JSON array of strings; empty when valid).
#[wasm_bindgen]
pub fn validate(doc_json: &str) -> Result<String, JsValue> {
    to_json(&doc_from(doc_json)?.validate())
}

/// Validation with multi-material assembly notes: `{"errors": […], "warnings": […]}`. The
/// errors are `validate`'s; the warnings are [`Document::material_warnings`] naming volumes
/// whose assigned material differs from the base document material.
#[wasm_bindgen(js_name = validateWithWarnings)]
pub fn validate_with_warnings(doc_json: &str) -> Result<String, JsValue> {
    let d = doc_from(doc_json)?;
    to_json(&serde_json::json!({
        "errors": d.validate(),
        "warnings": d.material_warnings(),
    }))
}

/// Compile a load-density `fn` and sample it for the setup editor (M11). `lo`/`hi` are the
/// requested sample range in face-local mm, used only when the fn has no bands (a plain
/// body); the fn's own band domain is used otherwise. Samples sit at in-plane y = 0 — a fn
/// of both x and y previews its x slice. The integral is the trapezoid over those samples,
/// per 1 mm of face width; the applied resultant uses the real face areas. Checks list the
/// document validate() strings this fn would raise.
#[wasm_bindgen(js_name = loadFnProbe)]
pub fn load_fn_probe(src: &str, lo: f64, hi: f64) -> Result<String, JsValue> {
    let f = match fieldsmith_doc::loaddist::LoadFn::compile(src) {
        Ok(f) => f,
        Err(e) => {
            return to_json(&serde_json::json!({ "ok": false, "error": e }));
        }
    };
    let (d, from): ((f64, f64), &str) = match f.domain() {
        Some(d) => (d, "bands"),
        None => ((lo, hi), "requested"),
    };
    let n = 121usize;
    let mut xs = Vec::with_capacity(n);
    let mut q = Vec::with_capacity(n);
    for i in 0..n {
        let x = d.0 + (d.1 - d.0) * i as f64 / (n - 1).max(1) as f64;
        xs.push(x);
        q.push(f.eval(x, 0.0));
    }
    // Per-1-mm-of-width integral of the sampled curve (the applied total scales with the
    // real facet areas; this is the shape-check number only).
    let mut integral = 0.0f64;
    for i in 1..n {
        integral += 0.5 * (q[i - 1] + q[i]) * (xs[i] - xs[i - 1]);
    }
    to_json(&serde_json::json!({
        "ok": true,
        "domain": { "lo": d.0, "hi": d.1, "from": from },
        "bands": f.bands().iter().map(|b| serde_json::json!({ "lo": b.lo, "hi": b.hi })).collect::<Vec<_>>(),
        "xs": xs,
        "q": q,
        "integral": integral,
        "checks": f.static_checks("load"),
    }))
}

/// Compile and sample a world-space spatial boundary-condition expression `f(x, y, z, r)`
/// (`pressure_fn`, `temp_fn`, `h_fn`, `tinf_fn`, `q_fn`) with document `let` variables in
/// scope, returning 121 preview points along its primary coordinate (`x`, `y`, `z`, or `r`).
#[wasm_bindgen(js_name = spatialFnProbe)]
pub fn spatial_fn_probe(
    src: &str,
    doc_json: &str,
    lo: f64,
    hi: f64,
    non_negative: bool,
) -> Result<String, JsValue> {
    let lets: Vec<(String, f64)> = serde_json::from_str::<Document>(doc_json)
        .ok()
        .map(|d| d.lets.iter().map(|l| (l.name.clone(), l.value)).collect())
        .unwrap_or_default();
    let f = match fieldsmith_doc::spatial::SpatialFn::compile_with_lets(src, &lets) {
        Ok(f) => f,
        Err(e) => {
            return to_json(&serde_json::json!({ "ok": false, "error": e }));
        }
    };
    let coord = f.primary_coord();
    let (d, from): ((f64, f64), &str) = match f.domain() {
        Some((a, b)) if b > a => ((a, b), "domain"),
        _ => {
            let b = if hi > lo { hi } else { lo + 50.0 };
            ((lo, b), "requested")
        }
    };
    let n = 121usize;
    let mut xs = Vec::with_capacity(n);
    let mut ys = Vec::with_capacity(n);
    let mut y_min = f64::INFINITY;
    let mut y_max = f64::NEG_INFINITY;
    for i in 0..n {
        let u = d.0 + (d.1 - d.0) * i as f64 / (n - 1).max(1) as f64;
        let p = match coord {
            fieldsmith_doc::spatial::SpatialCoord::X | fieldsmith_doc::spatial::SpatialCoord::R => {
                [u, 0.0, 0.0]
            }
            fieldsmith_doc::spatial::SpatialCoord::Y => [0.0, u, 0.0],
            fieldsmith_doc::spatial::SpatialCoord::Z => [0.0, 0.0, u],
        };
        let v = f.eval(p);
        if v.is_finite() {
            y_min = y_min.min(v);
            y_max = y_max.max(v);
        }
        xs.push(u);
        ys.push(v);
    }
    to_json(&serde_json::json!({
        "ok": true,
        "coord": coord.name(),
        "domain": { "lo": d.0, "hi": d.1, "from": from },
        "bands": f.bands().iter().map(|b| serde_json::json!({ "lo": b.lo, "hi": b.hi })).collect::<Vec<_>>(),
        "xs": xs,
        "ys": ys,
        "min": if y_min.is_finite() { Some(y_min) } else { None },
        "max": if y_max.is_finite() { Some(y_max) } else { None },
        "checks": f.static_checks("spatial_fn", non_negative),
    }))
}

/// The built-in material library (JSON array).
#[wasm_bindgen]
pub fn material_library() -> Result<String, JsValue> {
    to_json(&materials::library())
}

#[derive(Serialize)]
struct ShaderOut {
    source: String,
    bounds: Option<[[f64; 3]; 2]>,
    /// `vec2 fs_ident(vec3 p)` — (leaf index, face code) of the nearest active leaf surface.
    ident: String,
    /// Leaf ids in `fs_ident` index order.
    leaves: Vec<String>,
    /// Mesh texture specs to bind as `u_mesh{slot}` / `u_mesh{slot}p`.
    meshes: Vec<MeshTexOut>,
    /// Filled documents: the program carries `vec4 fs_core(vec3 p)` (the interior pass).
    core: bool,
    /// `u_param` grid spec when the core pass wants a texture (a single-node grid embeds a
    /// literal instead); the data rides [`preview_fill_param_data`] as a typed array.
    grid: Option<ParamGridOut>,
}

#[derive(Serialize)]
struct ParamGridOut {
    dims: [usize; 3],
    origin: [f64; 3],
    spacing: f64,
}

/// One mesh texture spec for the JS side. The registry key travels as 16 hex digits
/// because u64 numbers lose precision beyond 2^53 in JavaScript; `key_from_hex` reads
/// them back.
#[derive(Serialize)]
struct MeshTexOut {
    slot: usize,
    key_hex: String,
    dims: [usize; 3],
    origin: [f64; 3],
    spacing: f64,
    patch: bool,
}

fn mesh_tex_out(t: &glsl::MeshTex) -> MeshTexOut {
    MeshTexOut {
        slot: t.slot,
        key_hex: format!("{:016x}", t.key),
        dims: t.dims,
        origin: t.origin,
        spacing: t.spacing,
        patch: t.patch,
    }
}

const NO_IDENT: &str = "vec2 fs_ident(vec3 p) { return vec2(-1.0, 0.0); }\n";

fn bounds_of(e: &Expr) -> Option<[[f64; 3]; 2]> {
    let b = expr::bounds(e);
    if b.is_empty() {
        None
    } else {
        Some([b.lo, b.hi])
    }
}

/// GLSL for the body field plus its bounding box. On a filled document this is the shared
/// viewport program: the body field exactly as before, plus `vec4 fs_core(vec3 p)` — the
/// fill with the outer skin removed — with `core`/`grid` saying so. The core pass's
/// parameter grid is the pre-analysis preview look (`fieldsmith_core::fill::preview_fill`):
/// uniformly at the spec's ρmax, on precisely the grid the graded build uses, so the
/// analysis arrival can swap the texture instead of recompiling. A transiently invalid
/// fill degrades to body-only (`core: false`); `validate` owns the error UX.
#[wasm_bindgen]
pub fn body_shader(doc_json: &str) -> Result<String, JsValue> {
    let doc = doc_from(doc_json)?;
    let e = expr::compile_body(&doc);
    match fieldsmith_core::fill::preview_fill(&doc) {
        Ok(fx) => {
            let g = glsl::generate_viewport(&e, Some(&fx));
            let (ident, leaves) = glsl::ident_with_slots(&doc, &g.slots);
            to_json(&ShaderOut {
                source: g.source,
                bounds: bounds_of(&e),
                ident,
                leaves,
                meshes: g.meshes.iter().map(mesh_tex_out).collect(),
                core: true,
                grid: (fx.param.data.len() > 1).then_some(ParamGridOut {
                    dims: fx.param.dims,
                    origin: fx.param.origin,
                    spacing: fx.param.spacing,
                }),
            })
        }
        Err(_) => {
            let g = glsl::generate(&e);
            let (ident, leaves) = glsl::ident(&doc);
            to_json(&ShaderOut {
                source: g.source,
                bounds: bounds_of(&e),
                ident,
                leaves,
                meshes: g.meshes.iter().map(mesh_tex_out).collect(),
                core: false,
                grid: None,
            })
        }
    }
}

/// Data for the `u_param` texture bound from a `bodyShader` grid spec (f32, row-major with
/// x fastest). Re-derived per call — cheap, the preview look carries no stress probe — and
/// always in sync with the grid spec the same document's `bodyShader` reported.
#[wasm_bindgen(js_name = previewFillParamData)]
pub fn preview_fill_param_data(doc_json: &str) -> Result<Float32Array, JsValue> {
    let doc = doc_from(doc_json)?;
    let fx = fieldsmith_core::fill::preview_fill(&doc).map_err(js_err)?;
    Ok(Float32Array::from(fx.param.data.as_slice()))
}

/// GLSL for one shape as placed in the model (ancestor transforms and patterns applied),
/// ignoring its boolean role — used to draw a selected cutter as a ghost.
#[wasm_bindgen]
pub fn shape_shader(doc_json: &str, id: &str) -> Result<String, JsValue> {
    let doc = doc_from(doc_json)?;
    let e = expr::placed_shape(&doc, id).unwrap_or(Expr::Empty);
    let g = glsl::generate(&e);
    to_json(&ShaderOut {
        source: g.source,
        bounds: bounds_of(&e),
        ident: NO_IDENT.into(),
        leaves: vec![],
        meshes: g.meshes.iter().map(mesh_tex_out).collect(),
        core: false,
        grid: None,
    })
}

/// GLSL `vec4 fs_overlay(vec3 p, float eps)` highlighting coloured groups of shape faces.
/// `items_json`: `[{"selectors": [{"shape", "face"}], "color": [r, g, b]}]`.
#[wasm_bindgen]
pub fn overlay_shader(doc_json: &str, items_json: &str) -> Result<String, JsValue> {
    let doc = doc_from(doc_json)?;
    let items: Vec<glsl::OverlayItem> = serde_json::from_str(items_json).map_err(js_err)?;
    Ok(glsl::overlay(&doc, &items))
}

/// Evaluate the body field at packed points `[x0, y0, z0, x1, …]`; returns `[d, gx, gy, gz, …]`.
#[wasm_bindgen]
pub fn eval_body(doc_json: &str, points: &[f64]) -> Result<Vec<f64>, JsValue> {
    let doc = doc_from(doc_json)?;
    let e = expr::compile_body(&doc);
    let mut out = Vec::with_capacity(points.len() / 3 * 4);
    for &p in points.as_chunks::<3>().0 {
        let d = expr::eval(&e, p);
        out.extend_from_slice(&[d.v, d.g[0], d.g[1], d.g[2]]);
    }
    Ok(out)
}

/// Evaluate the interior (core) field of the preview fill at packed points `[x0, y0, z0, x1, …]`;
/// returns `[d, gx, gy, gz, …]`. The Rust twin of the shader's `fs_core` — the V16 case
/// compares them point-for-point.
#[wasm_bindgen]
pub fn eval_core(doc_json: &str, points: &[f64]) -> Result<Vec<f64>, JsValue> {
    let doc = doc_from(doc_json)?;
    let fx = fieldsmith_core::fill::preview_fill(&doc).map_err(js_err)?;
    let mut out = Vec::with_capacity(points.len() / 3 * 4);
    for &p in points.as_chunks::<3>().0 {
        let d = fx.removed_skin(p);
        out.extend_from_slice(&[d.v, d.g[0], d.g[1], d.g[2]]);
    }
    Ok(out)
}

/// [`eval_core`] with the parameter grid supplied explicitly: `param` (f32, row-major x
/// fastest) replaces the preview fill's own data, so both sides of the V16 comparison can
/// consume the *exact texel values* the GPU texture holds. Some stacks quantize float-texture
/// uploads to half precision (measured on ANGLE/NVIDIA: fp16 quantum 0.0625 at |p| ≈ 65).
#[wasm_bindgen]
pub fn eval_core_with_param(
    doc_json: &str,
    param: &[f32],
    points: &[f64],
) -> Result<Vec<f64>, JsValue> {
    let doc = doc_from(doc_json)?;
    let mut fx = fieldsmith_core::fill::preview_fill(&doc).map_err(js_err)?;
    let n = fx.param.dims[0] * fx.param.dims[1] * fx.param.dims[2];
    if param.len() != n {
        return Err(js_err(format!(
            "param grid is {} values, the fill's dims are {:?}",
            param.len(),
            fx.param.dims
        )));
    }
    fx.param.data = param.to_vec();
    let mut out = Vec::with_capacity(points.len() / 3 * 4);
    for &p in points.as_chunks::<3>().0 {
        let d = fx.removed_skin(p);
        out.extend_from_slice(&[d.v, d.g[0], d.g[1], d.g[2]]);
    }
    Ok(out)
}

#[derive(Serialize)]
struct Pick {
    t: f64,
    point: [f64; 3],
    normal: [f64; 3],
    shape: Option<String>,
    face: Option<String>,
    /// Surface patch of the hit on a mesh leaf (`mesh1.p3` selectors), `None` for
    /// primitive faces or when no leaf claims the point.
    patch: Option<u32>,
}

/// Cast a ray against the body; returns the hit and the shape/face it lies on, or `null`.
#[wasm_bindgen]
pub fn pick(
    doc_json: &str,
    ox: f64,
    oy: f64,
    oz: f64,
    dx: f64,
    dy: f64,
    dz: f64,
) -> Result<String, JsValue> {
    let doc = doc_from(doc_json)?;
    let e = expr::compile_body(&doc);
    let Some(t) = expr::raymarch(&e, [ox, oy, oz], [dx, dy, dz], 1e5) else {
        return Ok("null".into());
    };
    let dir = fieldsmith_field::dual::normalize([dx, dy, dz]);
    let point = fieldsmith_field::dual::add([ox, oy, oz], fieldsmith_field::dual::scale(dir, t));
    let d = expr::eval(&e, point);
    let surf = expr::identify_surface(&doc, point);
    let patch = surf
        .as_ref()
        .and_then(|(id, _, _)| expr::placed_shape(&doc, id))
        .and_then(|e| expr::eval_mesh_patch(&e, point))
        .map(|p| p as u32);
    to_json(&Pick {
        t,
        point,
        normal: fieldsmith_field::dual::normalize(d.g),
        shape: surf.as_ref().map(|s| s.0.clone()),
        face: surf.as_ref().map(|s| s.1.name().to_string()),
        patch,
    })
}

/// Import parameters from JS: units / up override the kind defaults, `voxel` requests a
/// spacing (mm), `src` is provenance, `ids` are the document's existing node ids so the
/// generated ids stay unique.
#[derive(serde::Deserialize)]
struct ImportOptions {
    units: Option<String>,
    up: Option<String>,
    voxel: Option<f64>,
    #[serde(default)]
    src: String,
    #[serde(default)]
    ids: Vec<String>,
    /// STEP tessellation chord override (mm, sagitta); `None` = derived default.
    #[serde(default)]
    step_chord: Option<f64>,
}

/// Import a GLB / STL / OBJ / 3MF / STEP (`kind`: "glb" | "stl" | "obj" | "3mf" | "step")
/// into documented mesh nodes,
/// voxelising and hydrating the session registry. `opts_json`: `{units?, up?, voxel?,
/// src?, ids?, step_chord?}`. Returns `ImportOut` JSON — the nodes to splice into
/// `doc.root` plus an honest per-part report (tris, welded verts, patches, open edges,
/// bounds, hash, cell budget and timings).
#[wasm_bindgen(js_name = importMesh)]
pub fn import_mesh(bytes: &[u8], kind: &str, opts_json: &str) -> Result<String, JsValue> {
    let o: ImportOptions = serde_json::from_str(opts_json).map_err(js_err)?;
    let opts = fieldsmith_core::import::ImportOpts {
        units: o.units.as_deref(),
        up: o.up.as_deref(),
        voxel: o.voxel,
        src: &o.src,
        taken: &o.ids,
        step_chord: o.step_chord,
    };
    let out = fieldsmith_core::import::import_mesh(kind, bytes, &opts)?;
    to_json(&out)
}

/// One hydrated mesh grid ready for `Data3DTexture` upload: the distance sampler and, when
/// the import segmented patches, the parallel `u16` patch grid. Typed arrays are copies,
/// not wasm-memory views.
#[wasm_bindgen]
pub struct GridOut {
    key_hex: String,
    origin: [f64; 3],
    spacing: f64,
    dims: [usize; 3],
    patch: bool,
    dist: Float32Array,
    patch_data: Option<Uint16Array>,
}

#[wasm_bindgen]
impl GridOut {
    /// The registry key as 16 hex digits (`u_mesh{slot}` binding key).
    #[wasm_bindgen(js_name = keyHex)]
    pub fn key_hex(&self) -> String {
        self.key_hex.clone()
    }
    /// Grid node at `[ox, oy, oz]` (mm).
    #[wasm_bindgen(js_name = origin)]
    pub fn origin(&self) -> Float64Array {
        Float64Array::from(&self.origin[..])
    }
    /// Node spacing (mm).
    #[wasm_bindgen(js_name = spacing)]
    pub fn spacing(&self) -> f64 {
        self.spacing
    }
    /// Grid dims `[nx, ny, nz]`.
    #[wasm_bindgen(js_name = dims)]
    pub fn dims(&self) -> Uint32Array {
        Uint32Array::from(
            self.dims
                .iter()
                .map(|&d| d as u32)
                .collect::<Vec<u32>>()
                .as_slice(),
        )
    }
    /// Whether a parallel patch grid accompanies the distance grid.
    #[wasm_bindgen(js_name = patch)]
    pub fn patch(&self) -> bool {
        self.patch
    }
    /// Signed distances (f32, row-major `x` fastest — matches `Grid3::at` layout).
    #[wasm_bindgen(js_name = dist)]
    pub fn dist(&self) -> Float32Array {
        self.dist.clone()
    }
    /// Patch ids (u16, same layout; `u16::MAX` = unclaimed), `None` when unpatched.
    #[wasm_bindgen(js_name = patchData)]
    pub fn patch_data(&self) -> Option<Uint16Array> {
        self.patch_data.clone()
    }
}

/// Read a hydrated mesh grid by its 16-hex registry key (`keyHex` of a `MeshTexOut`,
/// or a mesh node's `hash`). Errors naming the reason when the key is malformed or the
/// registry has no entry — say, document loaded without its `.fsmz`.
#[wasm_bindgen(js_name = meshGrid)]
pub fn mesh_grid(key_hex: &str) -> Result<GridOut, JsValue> {
    let key = fieldsmith_field::meshfield::key_from_hex(key_hex);
    if key == 0 {
        return Err(js_err(format!("'{key_hex}' is not a mesh grid key")));
    }
    let f = fieldsmith_field::meshfield::lookup(key).ok_or_else(|| {
        js_err(format!(
            "mesh grid {key_hex} is not hydrated — open the .fsmz sidecar or re-import first"
        ))
    })?;
    Ok(GridOut {
        key_hex: format!("{key:016x}"),
        origin: f.dist.origin,
        spacing: f.dist.spacing,
        dims: f.dist.dims,
        patch: f.patch.is_some(),
        dist: Float32Array::from(f.dist.data.as_slice()),
        patch_data: f.patch.as_ref().map(|p| Uint16Array::from(p.as_slice())),
    })
}

/// Payload for `hydrate_mesh`: one mesh grid plus the import metadata that rides alongside
/// it, in the exact shape `mesh_grid` hands out (dist row-major `x` fastest; patch cells
/// `u16::MAX` where nothing is claimed).
#[derive(serde::Deserialize)]
struct HydrateMesh {
    key: String,
    origin: [f64; 3],
    spacing: f64,
    dims: [usize; 3],
    bbox: [f64; 6],
    tris: u32,
    patches: u32,
    open_edges: u32,
}

/// Hydrate the mesh-grid registry from arrays the JS side holds (a worker relaunching
/// after an edit, or the main thread after an import whose voxelisation ran elsewhere).
/// The arrays are the same encodings `mesh_grid` emits: dist little-endian f32, patch
/// little-endian u16 (`u16::MAX` = unclaimed). Returns the hydrated key as 16 hex digits.
#[wasm_bindgen(js_name = hydrateMesh)]
pub fn hydrate_mesh(
    spec_json: &str,
    dist: &[f32],
    patch: Option<Vec<u16>>,
) -> Result<String, JsValue> {
    let i: HydrateMesh = serde_json::from_str(spec_json).map_err(js_err)?;
    let key = fieldsmith_field::meshfield::key_from_hex(&i.key);
    if key == 0 {
        return Err(js_err(format!("'{}' is not a mesh grid key", i.key)));
    }
    let cells: usize = i.dims.iter().product();
    if dist.len() != cells {
        return Err(js_err(format!(
            "dist carries {} values, its dims [{}] expect {cells}",
            dist.len(),
            i.dims
                .iter()
                .map(|d| d.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        )));
    }
    if let Some(p) = &patch {
        if p.len() != cells {
            return Err(js_err(format!(
                "patch grid carries {} ids, its dims expect {cells}",
                p.len()
            )));
        }
    }
    let field = fieldsmith_field::meshfield::MeshField {
        dist: std::sync::Arc::new(fieldsmith_field::lattice::Grid3 {
            origin: i.origin,
            spacing: i.spacing,
            dims: i.dims,
            data: dist.to_vec(),
        }),
        patch: patch.map(std::sync::Arc::new),
        meta: fieldsmith_field::meshfield::MeshMeta {
            bbox: fieldsmith_field::Aabb {
                lo: [i.bbox[0], i.bbox[1], i.bbox[2]],
                hi: [i.bbox[3], i.bbox[4], i.bbox[5]],
            },
            tris: i.tris,
            patches: i.patches,
            open_edges: i.open_edges,
        },
    };
    if !field.dist.data.iter().all(|v| v.is_finite()) {
        return Err(js_err("dist carries a non-finite value"));
    }
    fieldsmith_field::meshfield::hydrate(key, field);
    Ok(format!("{key:016x}"))
}

/// Whether a mesh grid key is hydrated (`false` for a malformed key).
#[wasm_bindgen(js_name = meshHydrated)]
pub fn mesh_hydrated(key_hex: &str) -> bool {
    let key = fieldsmith_field::meshfield::key_from_hex(key_hex);
    key != 0 && fieldsmith_field::meshfield::lookup(key).is_some()
}

/// Open a `.fsmz` sidecar: inflate the entries, parse `doc.fsm`, cross-check against
/// `manifest.json` and hydrate the mesh-grid registry. Returns `{doc, manifest}` JSON —
/// the document plus the parsed manifest (grid placements and CRCs).
#[wasm_bindgen(js_name = loadFsmz)]
pub fn load_fsmz(bytes: &[u8]) -> Result<String, JsValue> {
    to_json(&fieldsmith_core::fsmz::load(bytes)?)
}

/// Write the `.fsmz` sidecar for the document (`saveFsmz` takes the doc JSON exactly as
/// the editor holds it). Errors naming the hash when a mesh grid is not hydrated —
/// re-import the source or load its sidecar first.
#[wasm_bindgen(js_name = saveFsmz)]
pub fn save_fsmz(doc_json: &str) -> Result<Vec<u8>, JsValue> {
    let doc = doc_from(doc_json)?;
    fieldsmith_core::fsmz::save(&doc).map_err(js_err)
}

/// Faces a node exposes for region selection (JSON array of face names).
#[wasm_bindgen]
pub fn node_faces(doc_json: &str, id: &str) -> Result<String, JsValue> {
    let doc = doc_from(doc_json)?;
    let faces: Vec<&str> = doc
        .find(id)
        .and_then(expr::node_prim)
        .map(|p| {
            fieldsmith_field::prim::faces_of(&p)
                .iter()
                .map(|f| f.name())
                .collect()
        })
        .unwrap_or_default();
    to_json(&faces)
}

/// Body bounding box `[[lo], [hi]]` or `null`.
#[wasm_bindgen]
pub fn body_bounds(doc_json: &str) -> Result<String, JsValue> {
    let doc = doc_from(doc_json)?;
    to_json(&bounds_of(&expr::compile_body(&doc)))
}

/// Wall-clock milliseconds (durations only; the browser wall clock is the monotonic-enough
/// stand-in here).
fn clock() -> f64 {
    js_sys::Date::now()
}

#[derive(Serialize)]
struct AnalysisMeta {
    provenance: fieldsmith_core::Provenance,
    /// Per-case summaries: name, maxima and the solve report (big arrays skipped).
    cases: Vec<fieldsmith_core::CaseResult>,
    max_layer_peel: Vec<f64>,
    mass_g: f64,
    yield_strength: f64,
    yield_z: f64,
    shear_z: f64,
    build_angles: [f64; 2],
    best_build_angles: [f64; 2],
    min_peak_peel: f64,
    worst_build_angles: [f64; 2],
    max_peak_peel: f64,
    poisson: f64,
    /// First mode frequencies when the caller asked for a modal run alongside the statics.
    modes: Option<fieldsmith_solve::ModalResult>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    transient: Vec<fieldsmith_core::transient::TransientCaseReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    system: Option<fieldsmith_core::declarative_system::DeclarativeSystemVisual>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    machine: Option<fieldsmith_solve::machine::CompensationResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    channel: Option<fieldsmith_core::channel::CoupledChannelResult>,
}

/// One analysis, kept in wasm and queried through typed-array getters.
#[wasm_bindgen]
pub struct AnalysisOut {
    a: fieldsmith_core::Analysis,
}

/// Run the analysis pipeline. `h` targets an element size (mm), `dofs` a degree-of-freedom
/// count; pass one, leave the other `None`. A `solve modes=<n>` on the document adds the
/// first mode frequencies (`metaJson.modes`, in Hz, ascending), solved on the same mesh as
/// the static cases. Errors are user-fixable setup issues ("add a support: …").
#[wasm_bindgen(js_name = analyse)]
pub fn analyse(
    doc_json: &str,
    h: Option<f64>,
    dofs: Option<usize>,
    equilibrate: Option<bool>,
) -> Result<AnalysisOut, JsValue> {
    let doc = doc_from(doc_json)?;
    let res = match (h, dofs) {
        (Some(h), _) => Resolution::Size(h),
        (_, Some(n)) => Resolution::Dofs(n),
        (None, None) => Resolution::Dofs(150_000),
    };
    let modes =
        fieldsmith_core::contracts::required_modes_for_asserts(doc.solve.modes, &doc.asserts);
    let a =
        core_analyse_full(&doc, res, clock, modes, equilibrate.unwrap_or(false)).map_err(js_err)?;
    Ok(AnalysisOut { a })
}

#[wasm_bindgen]
impl AnalysisOut {
    /// Provenance, per-case maxima and material constants as one JSON object. Region values
    /// (`surface_region`) index the document's own `regions` array, which the caller has.
    #[wasm_bindgen(js_name = metaJson)]
    pub fn meta_json(&self) -> Result<String, JsValue> {
        to_json(&AnalysisMeta {
            provenance: self.a.provenance.clone(),
            cases: self.a.cases.clone(),
            max_layer_peel: self.a.cases.iter().map(|c| c.max_layer_peel).collect(),
            mass_g: self.a.mass_g,
            yield_strength: self.a.yield_strength,
            yield_z: self.a.yield_z,
            shear_z: self.a.shear_z,
            build_angles: self.a.build_angles,
            best_build_angles: self.a.best_build_angles,
            min_peak_peel: self.a.min_peak_peel,
            worst_build_angles: self.a.worst_build_angles,
            max_peak_peel: self.a.max_peak_peel,
            poisson: self.a.poisson,
            modes: self.a.modes.clone(),
            transient: self.a.transient.clone(),
            system: self.a.system.clone(),
            machine: self.a.machine.clone(),
            channel: self.a.channel.clone(),
        })
    }

    /// Nodal coordinates, 3 per node (mm).
    pub fn nodes(&self) -> Float64Array {
        let flat = self
            .a
            .mesh
            .nodes
            .iter()
            .flat_map(|p| p.iter())
            .copied()
            .collect::<Vec<f64>>();
        Float64Array::from(&flat[..])
    }

    /// Tetrahedral elements, 4 corner node ids each (`[tet[0], tet[1], tet[2], tet[3]]`).
    #[wasm_bindgen(js_name = tets)]
    pub fn tets(&self) -> Uint32Array {
        let mut flat = Vec::with_capacity(self.a.mesh.tets.len() * 4);
        for tet in &self.a.mesh.tets {
            flat.extend_from_slice(&tet[..4]);
        }
        Uint32Array::from(&flat[..])
    }

    /// Surface facets, 6 node ids each (corners, then midsides 01, 12, 20).
    #[wasm_bindgen(js_name = surfaceFacets)]
    pub fn surface_facets(&self) -> Uint32Array {
        let flat = self.a.surface.concat();
        Uint32Array::from(&flat[..])
    }

    /// Owning element index per surface facet.
    #[wasm_bindgen(js_name = surfaceOwner)]
    pub fn surface_owner(&self) -> Uint32Array {
        Uint32Array::from(&self.a.surface_owner[..])
    }

    /// Region index per surface facet (u32::MAX = no region).
    #[wasm_bindgen(js_name = surfaceRegion)]
    pub fn surface_region(&self) -> Uint32Array {
        Uint32Array::from(&self.a.surface_region[..])
    }

    /// Concatenated per-region facet sets, blocks in document order; block `ri` spans
    /// `regionFacetOffsets[ri] .. regionFacetOffsets[ri + 1]`. Unlike `surfaceRegion` a facet
    /// claimed by several regions appears in every claiming region's block.
    #[wasm_bindgen(js_name = regionFacetSets)]
    pub fn region_facet_sets(&self) -> Uint32Array {
        let flat: Vec<u32> = self.a.region_facet_sets.iter().flatten().copied().collect();
        Uint32Array::from(&flat[..])
    }

    /// Cumulative sizes of the `regionFacetSets` blocks, length = number of regions + 1.
    #[wasm_bindgen(js_name = regionFacetOffsets)]
    pub fn region_facet_offsets(&self) -> Uint32Array {
        let mut off = Vec::with_capacity(self.a.region_facet_sets.len() + 1);
        off.push(0);
        for set in &self.a.region_facet_sets {
            off.push(off[off.len() - 1] + set.len() as u32);
        }
        Uint32Array::from(&off[..])
    }

    /// Nodal displacement of one case, 3 per node (mm).
    pub fn u(&self, case: usize) -> Float64Array {
        Float64Array::from(&self.a.cases[case].u[..])
    }

    /// Nodal von Mises of one case (MPa).
    #[wasm_bindgen(js_name = vmNodal)]
    pub fn vm_nodal(&self, case: usize) -> Float64Array {
        Float64Array::from(&self.a.cases[case].von_mises[..])
    }

    /// Element-centroid von Mises of one case (MPa) — the readout statistic per V3.md.
    #[wasm_bindgen(js_name = vmElem)]
    pub fn vm_elem(&self, case: usize) -> Float64Array {
        Float64Array::from(&self.a.cases[case].vm_elem[..])
    }

    /// Element-centroid symmetric Cauchy stress tensor of one case (MPa), 6 per element
    /// (`[xx, yy, zz, xy, yz, xz]`).
    #[wasm_bindgen(js_name = stressElem)]
    pub fn stress_elem(&self, case: usize) -> Float64Array {
        let flat: Vec<f64> = self.a.cases[case]
            .stress_elem
            .iter()
            .flat_map(|s| s.iter().copied())
            .collect();
        Float64Array::from(&flat[..])
    }

    /// Element-centroid equivalent plastic strain of one case (`%`).
    #[wasm_bindgen(js_name = plasticStrainElem)]
    pub fn plastic_strain_elem(&self, case: usize) -> Float64Array {
        Float64Array::from(&self.a.cases[case].plastic_strain_elem[..])
    }

    /// Nodal 3D temperature gradient `[dT/dx, dT/dy, dT/dz]` (`°C/mm`, `3 * nn` floats)
    /// of one case; empty when the case is mechanical.
    #[wasm_bindgen(js_name = gradTNodal)]
    pub fn grad_t_nodal(&self, case: usize) -> Float64Array {
        Float64Array::from(self.a.cases[case].grad_t_nodal.as_deref().unwrap_or(&[]))
    }

    /// Max over cases of nodal von Mises (MPa).
    #[wasm_bindgen(js_name = vmEnvelope)]
    pub fn vm_envelope(&self) -> Float64Array {
        Float64Array::from(&self.a.envelope[..])
    }

    /// Max over cases of element-centroid von Mises (MPa).
    #[wasm_bindgen(js_name = vmElemEnvelope)]
    pub fn vm_elem_envelope(&self) -> Float64Array {
        Float64Array::from(&self.a.envelope_elem[..])
    }

    /// Element-centroid inter-layer peel utilization of one case (dimensionless).
    #[wasm_bindgen(js_name = peelElem)]
    pub fn peel_elem(&self, case: usize) -> Float64Array {
        Float64Array::from(&self.a.cases[case].peel_elem[..])
    }

    /// Max over cases of element-centroid inter-layer peel utilization (dimensionless).
    #[wasm_bindgen(js_name = peelElemEnvelope)]
    pub fn peel_elem_envelope(&self) -> Float64Array {
        Float64Array::from(&self.a.peel_envelope_elem[..])
    }

    /// Nodal temperature of one case (°C) — empty when the case is mechanical, so the
    /// caller checks `length` rather than a nullable handle.
    pub fn temperature(&self, case: usize) -> Float64Array {
        let t = match self.a.cases[case].temperature.as_deref() {
            Some(t) => t,
            None => &[],
        };
        Float64Array::from(t)
    }

    /// Nodal unilateral contact pressure of one case (MPa, ≥ 0) — empty when no contact is
    /// active on this case.
    #[wasm_bindgen(js_name = contactPressure)]
    pub fn contact_pressure(&self, case: usize) -> Float64Array {
        Float64Array::from(
            self.a
                .cases
                .get(case)
                .map(|c| c.contact_pressure.as_slice())
                .unwrap_or(&[]),
        )
    }

    /// How many mode shapes this analysis carries (0 without a `solve modes=` on the
    /// document). Shapes are mass-normalised displacements, one per requested mode.
    #[wasm_bindgen(js_name = modeShapeCount)]
    pub fn mode_shape_count(&self) -> usize {
        self.a.modes.as_ref().map_or(0, |m| m.shapes.len())
    }

    /// One mode shape's nodal displacements, 3 per node (same modal mass per mode — the
    /// eigensolver's shapes are re-anchored against the assembled mass matrix, so the
    /// amplitude scale is shared across modes and meshes). Empty when this analysis ran
    /// without modes or the index is out of range — the caller checks `modeShapeCount`
    /// and `length` rather than a nullable handle.
    #[wasm_bindgen(js_name = modeShape)]
    pub fn mode_shape(&self, mode: usize) -> Float64Array {
        let shape = self
            .a
            .modes
            .as_ref()
            .and_then(|m| m.shapes.get(mode))
            .map(|s| s.as_slice())
            .unwrap_or(&[]);
        Float64Array::from(shape)
    }

    #[wasm_bindgen(js_name = transientCaseCount)]
    pub fn transient_case_count(&self) -> usize {
        self.a.transient.len()
    }

    #[wasm_bindgen(js_name = transientStepCount)]
    pub fn transient_step_count(&self, ti: usize) -> usize {
        self.a
            .transient
            .get(ti)
            .map_or(0, |r| r.frames_temperature.len())
    }

    #[wasm_bindgen(js_name = transientTemperature)]
    pub fn transient_temperature(&self, ti: usize, step: usize) -> Float64Array {
        let s = self
            .a
            .transient
            .get(ti)
            .and_then(|r| r.frames_temperature.get(step))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        Float64Array::from(s)
    }

    #[wasm_bindgen(js_name = transientVmElem)]
    pub fn transient_vm_elem(&self, ti: usize, step: usize) -> Float64Array {
        let s = self
            .a
            .transient
            .get(ti)
            .and_then(|r| r.frames_vm_elem.get(step))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        Float64Array::from(s)
    }

    #[wasm_bindgen(js_name = transientVmNodal)]
    pub fn transient_vm_nodal(&self, ti: usize, step: usize) -> Float64Array {
        let s = self
            .a
            .transient
            .get(ti)
            .and_then(|r| r.frames_vm_nodal.get(step))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        Float64Array::from(s)
    }

    #[wasm_bindgen(js_name = transientU)]
    pub fn transient_u(&self, ti: usize, step: usize) -> Float64Array {
        let s = self
            .a
            .transient
            .get(ti)
            .and_then(|r| r.frames_u.get(step))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        Float64Array::from(s)
    }
}

#[derive(Serialize)]
struct CaseSummary {
    name: String,
    max_vm_elem: f64,
    max_displacement: f64,
}

#[derive(Serialize)]
struct FillInfo {
    family: String,
    mode: String,
    cell: f64,
    skin: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    skin_max: Option<f64>,
    rho_min: f64,
    rho_max: f64,
    curve: f64,
    min_wall: f64,
    /// Achieved design density after wall clamps (min, max) — what the lattice actually is.
    rho_design: [f64; 2],
    sigma_ref: f64,
    strength_coef: f64,
    strength_exp: f64,
    buckling_coef: f64,
    buckling_exp: f64,
    lattice_adjoint_sensitivity_sum: Vec<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hx: Option<fieldsmith_core::porous_hx::TpmsHxReport>,
    mass_g: f64,
    solid_mass_g: f64,
    fill_ms: f64,
    solve_ms: f64,
}

#[derive(Serialize)]
struct GradedMeta {
    provenance: Provenance,
    /// The graded re-solve, one per load case, same order as the solid cases.
    cases: Vec<fieldsmith_core::CaseResult>,
    max_layer_peel: Vec<f64>,
    /// Per-solid-case strength-utilization factor (the max element von Mises over the
    /// fraction-scaled law yield, see `fill::Graded`): `None` entries where the document
    /// material states no yield. Length and order = `cases`, mechanical slots only.
    yield_utilization: Vec<Option<f64>>,
    /// Per-solid-case buckling-utilization factor (the max lattice-element compressive
    /// magnitude over the buckling law's stress, see `fill::Graded`). Length and order
    /// = `cases`, mechanical slots only.
    buckling_utilization: Vec<f64>,
    /// Graded thermal cases (conduction through the fill's per-element conductivity map,
    /// expansion on the graded moduli), in `doc.thermalCases()` order; empty without
    /// `temperature`/`convection`/`flux` statements.
    thermal_cases: Vec<fieldsmith_core::CaseResult>,
    /// Solid-reference per-case maxima (before the fill was applied).
    solid_cases: Vec<CaseSummary>,
    fill: FillInfo,
    yield_strength: f64,
    yield_z: f64,
    shear_z: f64,
    build_angles: [f64; 2],
    best_build_angles: [f64; 2],
    min_peak_peel: f64,
    worst_build_angles: [f64; 2],
    max_peak_peel: f64,
    poisson: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    transient: Vec<fieldsmith_core::transient::TransientCaseReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    system: Option<fieldsmith_core::declarative_system::DeclarativeSystemVisual>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    channel: Option<fieldsmith_core::channel::CoupledChannelResult>,
}

/// A graded-fill analysis: the solid mesh plus the graded re-solve and fill result. The solid
/// reference numbers live in `metaJson.solidCases`; the getter surface exposes the graded
/// results (what the UI displays) and the fill itself.
#[wasm_bindgen]
pub struct GradedOut {
    base: Analysis,
    g: Graded,
    name: String,
    material: String,
}

/// Run the solid analysis and the graded fill re-solve in one call. `h`/`dofs` as in `analyse`.
#[wasm_bindgen(js_name = analyseGraded)]
pub fn analyse_graded(
    doc_json: &str,
    h: Option<f64>,
    dofs: Option<usize>,
) -> Result<GradedOut, JsValue> {
    let doc = doc_from(doc_json)?;
    let res = match (h, dofs) {
        (Some(h), _) => Resolution::Size(h),
        (_, Some(n)) => Resolution::Dofs(n),
        (None, None) => Resolution::Dofs(150_000),
    };
    let (a, g) = graded(&doc, res, clock).map_err(js_err)?;
    Ok(GradedOut {
        base: a,
        g,
        name: doc.name,
        material: doc.material,
    })
}

#[wasm_bindgen]
impl GradedOut {
    /// Provenance, graded per-case maxima, solid-reference maxima and the fill spec as one JSON
    /// object. `surfaceRegion` semantics are documented on `AnalysisOut`.
    #[wasm_bindgen(js_name = metaJson)]
    pub fn meta_json(&self) -> Result<String, JsValue> {
        to_json(&GradedMeta {
            provenance: self.base.provenance.clone(),
            cases: self.g.cases.clone(),
            max_layer_peel: self
                .g
                .cases
                .iter()
                .chain(&self.g.thermal_cases)
                .map(|c| c.max_layer_peel)
                .collect(),
            yield_utilization: self.g.yield_utilization.clone(),
            buckling_utilization: self.g.buckling_utilization.clone(),
            thermal_cases: self.g.thermal_cases.clone(),
            solid_cases: self
                .base
                .cases
                .iter()
                .map(|c| CaseSummary {
                    name: c.name.clone(),
                    max_vm_elem: c.max_vm_elem,
                    max_displacement: c.max_displacement,
                })
                .collect(),
            fill: {
                let (strength_coef, strength_exp) = fieldsmith_core::fill::law_strength_params(
                    self.g.spec.family,
                    self.g.spec.mode,
                );
                let (buckling_coef, buckling_exp) = fieldsmith_core::fill::law_buckling_params(
                    self.g.spec.family,
                    self.g.spec.mode,
                );
                FillInfo {
                    family: format!("{:?}", self.g.spec.family),
                    mode: format!("{:?}", self.g.spec.mode),
                    cell: self.g.spec.cell,
                    skin: self.g.spec.skin,
                    skin_max: self.g.spec.skin_max,
                    rho_min: self.g.spec.rho_min,
                    rho_max: self.g.spec.rho_max,
                    curve: self.g.spec.curve,
                    min_wall: self.g.spec.min_wall,
                    rho_design: self.g.rho_design,
                    sigma_ref: self.g.sigma_ref,
                    strength_coef,
                    strength_exp,
                    buckling_coef,
                    buckling_exp,
                    lattice_adjoint_sensitivity_sum: self.g.lattice_adjoint_sensitivity_sum.clone(),
                    hx: self.g.hx.clone(),
                    mass_g: self.g.mass_g,
                    solid_mass_g: self.g.solid_mass_g,
                    fill_ms: self.g.fill_ms,
                    solve_ms: self.g.solve_ms,
                }
            },
            yield_strength: self.base.yield_strength,
            yield_z: self.base.yield_z,
            shear_z: self.base.shear_z,
            build_angles: self.base.build_angles,
            best_build_angles: self.g.best_build_angles,
            min_peak_peel: self.g.min_peak_peel,
            worst_build_angles: self.g.worst_build_angles,
            max_peak_peel: self.g.max_peak_peel,
            poisson: self.base.poisson,
            transient: self.base.transient.clone(),
            system: self.base.system.clone(),
            channel: self.base.channel.clone(),
        })
    }

    /// Nodal coordinates of the solid mesh, 3 per node (mm).
    pub fn nodes(&self) -> Float64Array {
        let flat = self
            .base
            .mesh
            .nodes
            .iter()
            .flat_map(|p| p.iter())
            .copied()
            .collect::<Vec<f64>>();
        Float64Array::from(&flat[..])
    }

    /// Tetrahedral elements, 4 corner node ids each (`[tet[0], tet[1], tet[2], tet[3]]`).
    #[wasm_bindgen(js_name = tets)]
    pub fn tets(&self) -> Uint32Array {
        let mut flat = Vec::with_capacity(self.base.mesh.tets.len() * 4);
        for tet in &self.base.mesh.tets {
            flat.extend_from_slice(&tet[..4]);
        }
        Uint32Array::from(&flat[..])
    }

    /// Surface facets, 6 node ids each (corners, then midsides 01, 12, 20).
    #[wasm_bindgen(js_name = surfaceFacets)]
    pub fn surface_facets(&self) -> Uint32Array {
        Uint32Array::from(&self.base.surface.concat()[..])
    }

    /// Owning element index per surface facet.
    #[wasm_bindgen(js_name = surfaceOwner)]
    pub fn surface_owner(&self) -> Uint32Array {
        Uint32Array::from(&self.base.surface_owner[..])
    }

    /// Region index per surface facet (u32::MAX = no region).
    #[wasm_bindgen(js_name = surfaceRegion)]
    pub fn surface_region(&self) -> Uint32Array {
        Uint32Array::from(&self.base.surface_region[..])
    }

    /// Concatenated per-region facet sets of the solid base mesh, blocks in document order;
    /// see `AnalysisOut::region_facet_sets`.
    #[wasm_bindgen(js_name = regionFacetSets)]
    pub fn region_facet_sets(&self) -> Uint32Array {
        let flat: Vec<u32> = self
            .base
            .region_facet_sets
            .iter()
            .flatten()
            .copied()
            .collect();
        Uint32Array::from(&flat[..])
    }

    /// Cumulative sizes of the `regionFacetSets` blocks, length = number of regions + 1.
    #[wasm_bindgen(js_name = regionFacetOffsets)]
    pub fn region_facet_offsets(&self) -> Uint32Array {
        let mut off = Vec::with_capacity(self.base.region_facet_sets.len() + 1);
        off.push(0);
        for set in &self.base.region_facet_sets {
            off.push(off[off.len() - 1] + set.len() as u32);
        }
        Uint32Array::from(&off[..])
    }

    /// Graded nodal displacement of one case, 3 per node (mm).
    pub fn u(&self, case: usize) -> Float64Array {
        Float64Array::from(&self.g.cases[case].u[..])
    }

    /// Graded nodal von Mises of one case (MPa).
    #[wasm_bindgen(js_name = vmNodal)]
    pub fn vm_nodal(&self, case: usize) -> Float64Array {
        Float64Array::from(&self.g.cases[case].von_mises[..])
    }

    /// Graded element-centroid von Mises of one case (MPa) — the readout statistic per V3.md.
    #[wasm_bindgen(js_name = vmElem)]
    pub fn vm_elem(&self, case: usize) -> Float64Array {
        Float64Array::from(&self.g.cases[case].vm_elem[..])
    }

    /// Graded element-centroid symmetric Cauchy stress tensor of one case (MPa), 6 per element.
    #[wasm_bindgen(js_name = stressElem)]
    pub fn stress_elem(&self, case: usize) -> Float64Array {
        let flat: Vec<f64> = self.g.cases[case]
            .stress_elem
            .iter()
            .flat_map(|s| s.iter().copied())
            .collect();
        Float64Array::from(&flat[..])
    }

    /// Graded element-centroid equivalent plastic strain of one case (`%`).
    #[wasm_bindgen(js_name = plasticStrainElem)]
    pub fn plastic_strain_elem(&self, case: usize) -> Float64Array {
        Float64Array::from(&self.g.cases[case].plastic_strain_elem[..])
    }

    /// Nodal 3D temperature gradient of one mechanical case (always empty on mechanical slots).
    #[wasm_bindgen(js_name = gradTNodal)]
    pub fn grad_t_nodal(&self, case: usize) -> Float64Array {
        Float64Array::from(
            self.g
                .cases
                .get(case)
                .and_then(|c| c.grad_t_nodal.as_deref())
                .unwrap_or(&[]),
        )
    }

    /// Graded element-centroid stress tensor of one thermal case (MPa), 6 per element.
    #[wasm_bindgen(js_name = thermalStressElem)]
    pub fn thermal_stress_elem(&self, case: usize) -> Float64Array {
        let flat: Vec<f64> = self
            .g
            .thermal_cases
            .get(case)
            .map(|c| {
                c.stress_elem
                    .iter()
                    .flat_map(|s| s.iter().copied())
                    .collect()
            })
            .unwrap_or_default();
        Float64Array::from(&flat[..])
    }

    /// Graded nodal 3D temperature gradient of one thermal case (`°C/mm`, `3 * nn` floats).
    #[wasm_bindgen(js_name = thermalGradTNodal)]
    pub fn thermal_grad_t_nodal(&self, case: usize) -> Float64Array {
        let g = self
            .g
            .thermal_cases
            .get(case)
            .and_then(|c| c.grad_t_nodal.as_deref());
        Float64Array::from(g.unwrap_or(&[]))
    }

    /// Graded most-compressive principal stress of one case at the element centroids
    /// (MPa, ≤ 0) — the buckling indicator's load measure.
    #[wasm_bindgen(js_name = sigmaMinElem)]
    pub fn sigma_min_elem(&self, case: usize) -> Float64Array {
        Float64Array::from(&self.g.cases[case].sigma_min_elem[..])
    }

    /// Graded max over cases of nodal von Mises (MPa).
    #[wasm_bindgen(js_name = vmEnvelope)]
    pub fn vm_envelope(&self) -> Float64Array {
        Float64Array::from(&self.g.envelope[..])
    }

    /// Graded max over cases of element-centroid von Mises (MPa).
    #[wasm_bindgen(js_name = vmElemEnvelope)]
    pub fn vm_elem_envelope(&self) -> Float64Array {
        Float64Array::from(&self.g.envelope_elem[..])
    }

    /// Graded element-centroid inter-layer peel utilization of one mechanical case (dimensionless).
    #[wasm_bindgen(js_name = peelElem)]
    pub fn peel_elem(&self, case: usize) -> Float64Array {
        Float64Array::from(&self.g.cases[case].peel_elem[..])
    }

    /// Graded element-centroid inter-layer peel utilization of one thermal case (dimensionless).
    #[wasm_bindgen(js_name = thermalPeelElem)]
    pub fn thermal_peel_elem(&self, case: usize) -> Float64Array {
        let p = self
            .g
            .thermal_cases
            .get(case)
            .map(|c| c.peel_elem.as_slice());
        Float64Array::from(p.unwrap_or(&[]))
    }

    /// Graded max over cases of element-centroid inter-layer peel utilization (dimensionless).
    #[wasm_bindgen(js_name = peelElemEnvelope)]
    pub fn peel_elem_envelope(&self) -> Float64Array {
        Float64Array::from(&self.g.peel_envelope_elem[..])
    }

    /// Graded nodal unilateral contact pressure of one mechanical case (MPa, ≥ 0).
    #[wasm_bindgen(js_name = contactPressure)]
    pub fn contact_pressure(&self, case: usize) -> Float64Array {
        Float64Array::from(
            self.g
                .cases
                .get(case)
                .map(|c| c.contact_pressure.as_slice())
                .unwrap_or(&[]),
        )
    }

    /// Graded nodal unilateral contact pressure of one thermal case (MPa, ≥ 0).
    #[wasm_bindgen(js_name = thermalContactPressure)]
    pub fn thermal_contact_pressure(&self, case: usize) -> Float64Array {
        Float64Array::from(
            self.g
                .thermal_cases
                .get(case)
                .map(|c| c.contact_pressure.as_slice())
                .unwrap_or(&[]),
        )
    }

    /// Nodal 3D P2 Darcy–Forchheimer static pressure field (`kPa`, `mesh.nodes.len()` floats)
    /// when `doc.hx` is declared; empty `Float64Array` otherwise.
    #[wasm_bindgen(js_name = porousPressure)]
    pub fn porous_pressure(&self) -> Float64Array {
        Float64Array::from(self.g.porous_pressure_kpa.as_deref().unwrap_or(&[]))
    }

    /// Nodal temperature of one mechanical case (°C) — always empty: the graded `cases` are
    /// the mechanical re-solves, and a document's thermal statements re-solve through the
    /// core and surface via `thermalTemperature` (their per-case reports ride
    /// `metaJson().thermalCases`). The caller checks `length` rather than a nullable handle.
    pub fn temperature(&self, _case: usize) -> Float64Array {
        Float64Array::from(&[][..])
    }

    /// Nodal temperature of one graded thermal case (°C) — the conduction field solved
    /// through the fill's per-element conductivity map. Empty when the index is out of
    /// range or the document authored no thermal statements; the caller checks `length`
    /// and `metaJson().thermalCases.length` rather than a nullable handle.
    #[wasm_bindgen(js_name = thermalTemperature)]
    pub fn thermal_temperature(&self, case: usize) -> Float64Array {
        let t = self
            .g
            .thermal_cases
            .get(case)
            .and_then(|c| c.temperature.as_deref());
        Float64Array::from(t.unwrap_or(&[]))
    }

    /// Graded nodal displacement of one thermal case, 3 per node (mm). Empty on an
    /// out-of-range index; the caller checks `length` and `metaJson().thermalCases.length`.
    #[wasm_bindgen(js_name = thermalU)]
    pub fn thermal_u(&self, case: usize) -> Float64Array {
        let u = self.g.thermal_cases.get(case).map(|c| c.u.as_slice());
        Float64Array::from(u.unwrap_or(&[]))
    }

    /// Graded element-centroid von Mises of one thermal case (MPa) — the readout
    /// statistic per V3.md. Empty on an out-of-range index; the caller checks `length`
    /// and `metaJson().thermalCases.length`.
    #[wasm_bindgen(js_name = thermalVmElem)]
    pub fn thermal_vm_elem(&self, case: usize) -> Float64Array {
        let vm = self.g.thermal_cases.get(case).map(|c| c.vm_elem.as_slice());
        Float64Array::from(vm.unwrap_or(&[]))
    }

    /// Per-element class: 0 solid (skin, protected), 1 lattice, 2 void.
    pub fn class(&self) -> Uint8Array {
        Uint8Array::from(&self.g.class[..])
    }

    /// Per-element material fraction of the fill (1 solid, 0 void; the modulus input).
    #[wasm_bindgen(js_name = rhoElem)]
    pub fn rho_elem(&self) -> Float64Array {
        Float64Array::from(&self.g.rho_elem[..])
    }

    /// Exact 3D P2 self-adjoint compliance sensitivity `∂C / ∂ρ_e = -u_eᵀ (∂K_e / ∂ρ_e) u_e` (N·mm)
    /// per element (`VISION.md §5.2 Pillar III`).
    #[wasm_bindgen(js_name = dcDrhoElem)]
    pub fn dc_drho_elem(&self) -> Float64Array {
        Float64Array::from(&self.g.dc_drho_elem[..])
    }

    /// Graded fill parameter grid spec `[ox, oy, oz, spacing]` (mm).
    #[wasm_bindgen(js_name = fillParamSpec)]
    pub fn fill_param_spec(&self) -> Float64Array {
        let o = &self.g.fill.param.origin;
        Float64Array::from(&[o[0], o[1], o[2], self.g.fill.param.spacing][..])
    }

    /// Graded fill parameter grid dims `[nx, ny, nz]`.
    #[wasm_bindgen(js_name = fillParamDims)]
    pub fn fill_param_dims(&self) -> Uint32Array {
        let d = self.g.fill.param.dims.map(|x| x as u32);
        Uint32Array::from(&d[..])
    }

    /// Graded parameter values on the grid, row-major with x fastest (mm: sheet wall
    /// thickness or network level offset, after grading and min-wall clamps).
    #[wasm_bindgen(js_name = fillParamData)]
    pub fn fill_param_data(&self) -> Float32Array {
        Float32Array::from(&self.g.fill.param.data[..])
    }

    /// Export the stored graded fill at mesh spacing `h` (mm): meshes the filled field
    /// without re-solving. `metaJson` reports what the mesh is relative to the field
    /// (`what: "graded fill"`), including the mesh/field volume delta and any defects.
    pub fn export(&self, h: f64) -> Result<MeshOut, JsValue> {
        if !h.is_finite() || h <= 0.0 {
            return Err(js_err("mesh spacing h must be positive and finite (mm)"));
        }
        let field = Expr::Filled(Box::new(self.g.fill.clone()));
        export_field(&field, &self.name, &self.material, h, "graded fill", 0.0)
    }

    /// Slice the stored graded fill directly at height `z` (mm) with X/Y spacing `h` (mm),
    /// returning packed `[x0, y0, x1, y1, ...]` contour segments without meshing.
    #[wasm_bindgen(js_name = sliceFieldAt)]
    pub fn slice_field_at(&self, z: f64, h: f64) -> Float64Array {
        let field = Expr::Filled(Box::new(self.g.fill.clone()));
        let b = expr::bounds(&field);
        if b.is_empty() {
            return Float64Array::from(&[][..]);
        }
        let layer = fieldsmith_mesh::slice::slice_field(
            |p| expr::eval(&field, p).v,
            b.lo,
            b.hi,
            z,
            h.max(0.05),
        );
        Float64Array::from(&layer.packed_segments()[..])
    }

    /// Export the stored graded fill as a 3MF Slice Extension archive (`<s:slicestack>`)
    /// at layer height `layer_h` (mm) and X/Y grid spacing `h` (mm) without 3D meshing.
    #[wasm_bindgen(js_name = exportSliceStack3mf)]
    pub fn export_slice_stack_3mf(&self, layer_h: f64, h: f64) -> Result<Uint8Array, JsValue> {
        let field = Expr::Filled(Box::new(self.g.fill.clone()));
        let b = expr::bounds(&field);
        if b.is_empty() {
            return Err(js_err("document has no solid"));
        }
        let stack = fieldsmith_mesh::slice::slice_stack(
            |p| expr::eval(&field, p).v,
            b.lo,
            b.hi,
            layer_h.max(0.05),
            h.max(0.05),
        );
        let bytes =
            fieldsmith_mesh::slice::write_3mf_slicestack(&self.name, &self.material, &stack);
        Ok(Uint8Array::from(bytes.as_slice()))
    }

    #[wasm_bindgen(js_name = transientCaseCount)]
    pub fn transient_case_count(&self) -> usize {
        self.base.transient.len()
    }

    #[wasm_bindgen(js_name = transientStepCount)]
    pub fn transient_step_count(&self, ti: usize) -> usize {
        self.base
            .transient
            .get(ti)
            .map_or(0, |r| r.frames_temperature.len())
    }

    #[wasm_bindgen(js_name = transientTemperature)]
    pub fn transient_temperature(&self, ti: usize, step: usize) -> Float64Array {
        let s = self
            .base
            .transient
            .get(ti)
            .and_then(|r| r.frames_temperature.get(step))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        Float64Array::from(s)
    }

    #[wasm_bindgen(js_name = transientVmElem)]
    pub fn transient_vm_elem(&self, ti: usize, step: usize) -> Float64Array {
        let s = self
            .base
            .transient
            .get(ti)
            .and_then(|r| r.frames_vm_elem.get(step))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        Float64Array::from(s)
    }

    #[wasm_bindgen(js_name = transientVmNodal)]
    pub fn transient_vm_nodal(&self, ti: usize, step: usize) -> Float64Array {
        let s = self
            .base
            .transient
            .get(ti)
            .and_then(|r| r.frames_vm_nodal.get(step))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        Float64Array::from(s)
    }

    #[wasm_bindgen(js_name = transientU)]
    pub fn transient_u(&self, ti: usize, step: usize) -> Float64Array {
        let s = self
            .base
            .transient
            .get(ti)
            .and_then(|r| r.frames_u.get(step))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        Float64Array::from(s)
    }
}

#[derive(Serialize)]
struct ExportMeta {
    /// What was meshed: "solid" or "graded fill".
    what: &'static str,
    h: f64,
    verts: usize,
    tris: usize,
    field_volume: f64,
    field_err: f64,
    mesh_volume: f64,
    delta_pct: f64,
    open_edges: usize,
    non_manifold_edges: usize,
    orientation_defects: usize,
    degenerate_triangles: usize,
    self_intersections: usize,
    total_area_mm2: f64,
    overhang_area_mm2: f64,
    overhang_fraction: f64,
    max_overhang_deg: f64,
    build_ms: f64,
    mesh_ms: f64,
    ref_ms: f64,
    scan_ms: f64,
}

/// An export mesh: typed-array access to the triangles, a health report on `metaJson`, byte
/// writers for the download formats, and plane slicing for the layer preview.
#[wasm_bindgen]
pub struct MeshOut {
    m: TriMesh,
    name: String,
    material: String,
    meta: ExportMeta,
}

#[wasm_bindgen]
impl MeshOut {
    #[wasm_bindgen(js_name = metaJson)]
    pub fn meta_json(&self) -> Result<String, JsValue> {
        to_json(&self.meta)
    }

    /// Vertices, 3 per vertex (mm).
    pub fn verts(&self) -> Float64Array {
        let flat = self
            .m
            .verts
            .iter()
            .flat_map(|p| p.iter())
            .copied()
            .collect::<Vec<f64>>();
        Float64Array::from(&flat[..])
    }

    /// Triangles, 3 vertex ids each.
    pub fn tris(&self) -> Uint32Array {
        let flat = self
            .m
            .tris
            .iter()
            .flat_map(|t| t.iter())
            .copied()
            .collect::<Vec<u32>>();
        Uint32Array::from(&flat[..])
    }

    /// Binary STL bytes (millimetre units).
    #[wasm_bindgen(js_name = stlBytes)]
    pub fn stl_bytes(&self) -> Uint8Array {
        Uint8Array::from(self.m.write_stl().as_slice())
    }

    /// 3MF package bytes: the part name and material recorded, vertices translated into the
    /// positive octant (3MF requires it).
    #[wasm_bindgen(js_name = threeMfBytes)]
    pub fn three_mf_bytes(&self) -> Uint8Array {
        Uint8Array::from(self.m.write_3mf(&self.name, &self.material).as_slice())
    }

    /// Segments of the plane z through the mesh, packed `[x0, y0, x1, y1, …]` (mm): the
    /// contours of the exact exported mesh, for the layer preview.
    #[wasm_bindgen(js_name = sliceAt)]
    pub fn slice_at(&self, z: f64) -> Float64Array {
        Float64Array::from(&self.m.slice_at(z)[..])
    }
}

/// The export surface plus its measured health report. `build_ms` is time already spent
/// preparing `field` (the graded solve) so callers can show it separately.
fn export_field(
    field: &Expr,
    name: &str,
    material: &str,
    h: f64,
    what: &'static str,
    build_ms: f64,
) -> Result<MeshOut, JsValue> {
    let b = expr::bounds(field);
    if b.is_empty() {
        return Err(js_err("document has no solid"));
    }
    let t0 = clock();
    // Adaptive dual contouring: finer only near the surface, which is what makes GOAL's
    // 0.1 mm export budget reachable. The defect classes it carries on the graded fill
    // (flat wall tiles overlapping within multi-sheet cells, corner-snap degeneracies) are
    // the mesher's own version of the same fill-surface structure V8 classifies for the
    // uniform path; the measured class counts travel in `metaJson` below.
    let m = surface_adaptive(
        |p| {
            let d = expr::eval(field, p);
            Sample { v: d.v, g: d.g }
        },
        [b.lo[0] - h, b.lo[1] - h, b.lo[2] - h],
        [b.hi[0] + h, b.hi[1] + h, b.hi[2] + h],
        h,
        &AdaptiveOpts::default(),
    );
    let mesh_ms = clock() - t0;
    #[cfg(target_arch = "wasm32")]
    let t0 = clock();
    // Reference pair at the MESH spacing, not a coarser auto spacing: on TPMS fill fields
    // the interval's error is plate-thickness-quantisation and it grows with h, so a coarser
    // reference understates the volume and its Richardson band misses the truth (bracket
    // fill at h ≈ 0.35: −1.3 % off the converged integral while reporting ± 0.8 %). The
    // mesh-h pair keeps the reported band honest for the same ~0.6 s cost (see the
    // v8_ref_probe ladder: at h = 0.25 the pair's band is ± 0.76 % around −0.65 %).
    let v_field = fieldsmith_field::volume::volume(field, h);
    let ref_ms = clock() - t0;
    let v_mesh = m.volume();
    let delta = if v_field.volume > 0.0 {
        (v_mesh - v_field.volume) / v_field.volume * 100.0
    } else {
        f64::NAN
    };
    let t0 = clock();
    let d = m.defects();
    let ov = fieldsmith_core::overhang::evaluate_overhang(
        &m,
        field,
        fieldsmith_core::overhang::DEFAULT_BUILD_AXIS,
        fieldsmith_core::overhang::DEFAULT_OVERHANG_DEG,
    );
    let scan_ms = clock() - t0;
    let meta = ExportMeta {
        what,
        h,
        verts: m.verts.len(),
        tris: m.tris.len(),
        field_volume: v_field.volume,
        field_err: v_field.error,
        mesh_volume: v_mesh,
        delta_pct: delta,
        open_edges: d.open_edges,
        non_manifold_edges: d.non_manifold_edges,
        orientation_defects: d.orientation_defects,
        degenerate_triangles: d.degenerate_triangles,
        self_intersections: d.self_intersections,
        total_area_mm2: ov.total_area_mm2,
        overhang_area_mm2: ov.overhang_area_mm2,
        overhang_fraction: ov.overhang_fraction,
        max_overhang_deg: ov.max_overhang_deg,
        build_ms,
        mesh_ms,
        ref_ms,
        scan_ms,
    };
    Ok(MeshOut {
        m,
        name: name.to_string(),
        material: material.to_string(),
        meta,
    })
}

/// Export the solid body at mesh spacing `h` (mm). The reported field volume comes from the
/// same field the mesh was cut from, so the delta in `metaJson` is the mesher's
/// representation error, not a modelling difference.
#[wasm_bindgen(js_name = exportSolid)]
pub fn export_solid(doc_json: &str, h: f64) -> Result<MeshOut, JsValue> {
    if !h.is_finite() || h <= 0.0 {
        return Err(js_err("mesh spacing h must be positive and finite (mm)"));
    }
    let doc = doc_from(doc_json)?;
    let e = expr::compile_body(&doc);
    export_field(&e, &doc.name, &doc.material, h, "solid", 0.0)
}

/// Export the graded fill at mesh spacing `h` (mm), building the graded fill first (stress
/// solve included, ~5 s at the browser default). Reuse an existing `GradedOut` through its
/// `export` method when one is already solved.
#[wasm_bindgen(js_name = exportGraded)]
pub fn export_graded(doc_json: &str, h: f64) -> Result<MeshOut, JsValue> {
    if !h.is_finite() || h <= 0.0 {
        return Err(js_err("mesh spacing h must be positive and finite (mm)"));
    }
    let doc = doc_from(doc_json)?;
    let t0 = clock();
    let (_, g) = graded(&doc, Resolution::Dofs(150_000), clock).map_err(js_err)?;
    let field = expr::Expr::Filled(Box::new(g.fill));
    export_field(
        &field,
        &doc.name,
        &doc.material,
        h,
        "graded fill",
        clock() - t0,
    )
}

/// Slice the implicit field directly at height `z` (mm) with X/Y spacing `h` (mm) without
/// building a 3D surface mesh. Returns packed `[x0, y0, x1, y1, ...]` contour segments.
#[wasm_bindgen(js_name = sliceFieldAt)]
pub fn slice_field_at(
    doc_json: &str,
    z: f64,
    h: f64,
    solid: bool,
) -> Result<Float64Array, JsValue> {
    let doc = doc_from(doc_json)?;
    let body = expr::compile_body(&doc);
    let b = expr::bounds(&body);
    if b.is_empty() {
        return Ok(Float64Array::from(&[][..]));
    }
    let field = if doc.fill.is_some() && !solid {
        let (_, g) = graded(&doc, Resolution::Dofs(150_000), clock).map_err(js_err)?;
        expr::Expr::Filled(Box::new(g.fill))
    } else {
        body
    };
    let layer = fieldsmith_mesh::slice::slice_field(
        |p| expr::eval(&field, p).v,
        b.lo,
        b.hi,
        z,
        h.max(0.05),
    );
    Ok(Float64Array::from(&layer.packed_segments()[..]))
}

/// Export a 2D slice stack (`<s:slicestack>` in 3MF Slice Extension) directly from the
/// implicit field at layer height `layer_h` (mm) and X/Y grid spacing `h` (mm).
#[wasm_bindgen(js_name = exportSliceStack3mf)]
pub fn export_slice_stack_3mf(
    doc_json: &str,
    layer_h: f64,
    h: f64,
    solid: bool,
) -> Result<Uint8Array, JsValue> {
    let doc = doc_from(doc_json)?;
    let body = expr::compile_body(&doc);
    let b = expr::bounds(&body);
    if b.is_empty() {
        return Err(js_err("document has no solid"));
    }
    let field = if doc.fill.is_some() && !solid {
        let (_, g) = graded(&doc, Resolution::Dofs(150_000), clock).map_err(js_err)?;
        expr::Expr::Filled(Box::new(g.fill))
    } else {
        body
    };
    let stack = fieldsmith_mesh::slice::slice_stack(
        |p| expr::eval(&field, p).v,
        b.lo,
        b.hi,
        layer_h.max(0.05),
        h.max(0.05),
    );
    let bytes = fieldsmith_mesh::slice::write_3mf_slicestack(&doc.name, &doc.material, &stack);
    Ok(Uint8Array::from(bytes.as_slice()))
}

// ============================================================================
// Pluggable Multi-Physics Coupled Engineering Systems (Float-Bath & Propulsion)
// ============================================================================

/// Return the catalogue of registered [`CoupledEngineeringSystem`] domain packs,
/// including their field descriptors, design parameters `p`, epistemic parameters `θ`,
/// objective/constraint descriptors `Φ`, and preset scenarios.
#[wasm_bindgen(js_name = listCoupledSystems)]
pub fn list_coupled_systems() -> Result<String, JsValue> {
    use fieldsmith_solve::antenna::{
        analyze_drone_antenna, build_deadcat_drone_fsm, optimise_drone_antenna,
        DeadCatGeminiAntennaSystem, DroneAntennaDesignSpec,
    };
    use fieldsmith_solve::candle_flame::SolarCandleIgnitionSystem;
    use fieldsmith_solve::coupled_system::{
        AnnularSwirlSprayCombustorSystem, CoupledEngineeringSystem, NamedScenario,
        RegenerativeCooledNozzleSystem,
    };
    use fieldsmith_solve::fixings::FastenerFixingSystem;
    use fieldsmith_solve::float_bath::{CffCase, FloatBathCoaterDesignSystem};

    let case = CffCase::uk5_reference().map_err(js_err)?;
    let bath_sys = FloatBathCoaterDesignSystem::new(case, 10);
    let nozzle_sys = RegenerativeCooledNozzleSystem::default();
    let candle_sys = SolarCandleIgnitionSystem;
    let fixing_sys = FastenerFixingSystem::new();
    let drone_sys = DeadCatGeminiAntennaSystem::new();
    let swirl_sys = AnnularSwirlSprayCombustorSystem::default();
    let _ = (
        analyze_drone_antenna,
        build_deadcat_drone_fsm,
        optimise_drone_antenna,
        DroneAntennaDesignSpec::default,
    );

    let bath_scenarios = vec![
        NamedScenario {
            name: "A. Baseline (7.0% H₂, 90 mm Sill, Coater @ 27.5 m)".to_string(),
            description: "Nominal UK5 bath depth (90 mm sill), 7.0% H₂ mid-bath atmosphere, CVD coater at x = 27.5 m (28 kW), motors off".to_string(),
            design_p: vec![90.0, 27.5, 28.0, 7.0, 0.0, 0.0],
        },
        NamedScenario {
            name: "B. Hot-Zone Coater (x = 14.5 m Stretching Zone)".to_string(),
            description: "CVD coater placed in hot top-roll attenuation zone (x = 14.5 m), causing excessive T⁴ beam bow (> 0.24 mm) and varicose cooling stripe (> 14.2 Mdpt)".to_string(),
            design_p: vec![90.0, 14.5, 28.0, 7.0, 0.0, 0.0],
        },
        NamedScenario {
            name: "C. Naive Low-H₂ (4.2% H₂ on Deep 90 mm Sill)".to_string(),
            description: "Cuts mid-bath H₂ from 7.0% to 4.2% without shallowing the sill or activating linear motors, triggering cold-return chilling and excess sinuous Mdpt".to_string(),
            design_p: vec![90.0, 27.5, 28.0, 4.2, 0.0, 0.0],
        },
        NamedScenario {
            name: "D. Synthesised (65 mm Sill + 260 A Motors + 4.2% H₂)".to_string(),
            description: "Shallows transition sill to 65 mm to choke H³ cold-tin return, energises 260 A linear motors, positions coater at 28.5 m (34 kW), and cuts H₂ to 4.2%".to_string(),
            design_p: vec![65.0, 28.5, 34.0, 4.2, 260.0, 0.15],
        },
    ];

    let nozzle_scenarios = vec![
        NamedScenario {
            name: "A. Baseline Chamber (80 μm TBC, 0.42 kg/s H₂)".to_string(),
            description: "Nominal 1.80 mm throat channel, 1.10 mm CuCrZr liner, 80 μm YSZ TBC, 0.42 kg/s supercritical H₂".to_string(),
            design_p: vec![1.80, 1.10, 80.0, 0.42],
        },
        NamedScenario {
            name: "B. Uncoated Thin-Coolant-Flow (0 μm TBC, 0.30 kg/s H₂)".to_string(),
            description: "No TBC and reduced coolant mass flow — liner exceeds 860 K creep limit".to_string(),
            design_p: vec![1.80, 1.10, 0.0, 0.30],
        },
        NamedScenario {
            name: "C. Graded TBC + High-Velocity Throat (145 μm TBC, 0.38 kg/s H₂)".to_string(),
            description: "Tailored 1.55 mm throat channel + 145 μm TBC reduces wall temperature and H₂ mass flow simultaneously".to_string(),
            design_p: vec![1.55, 0.95, 145.0, 0.38],
        },
    ];

    let candle_scenarios = candle_sys.named_scenarios();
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

    to_json(&serde_json::json!([
        {
            "system_id": bath_sys.system_id(),
            "system_title": bath_sys.system_title(),
            "industry_sector": bath_sys.industry_sector(),
            "num_dofs": bath_sys.num_dofs(),
            "fields": bath_sys.field_descriptors(),
            "design_parameters": bath_sys.design_parameters(),
            "epistemic_parameters": bath_sys.epistemic_parameters(),
            "objectives": bath_sys.objective_descriptors(),
            "scenarios": bath_scenarios,
        },
        {
            "system_id": nozzle_sys.system_id(),
            "system_title": nozzle_sys.system_title(),
            "industry_sector": nozzle_sys.industry_sector(),
            "num_dofs": nozzle_sys.num_dofs(),
            "fields": nozzle_sys.field_descriptors(),
            "design_parameters": nozzle_sys.design_parameters(),
            "epistemic_parameters": nozzle_sys.epistemic_parameters(),
            "objectives": nozzle_sys.objective_descriptors(),
            "scenarios": nozzle_scenarios,
        },
        {
            "system_id": candle_sys.system_id(),
            "system_title": candle_sys.system_title(),
            "industry_sector": candle_sys.industry_sector(),
            "num_dofs": candle_sys.num_dofs(),
            "fields": candle_sys.field_descriptors(),
            "design_parameters": candle_sys.design_parameters(),
            "epistemic_parameters": candle_sys.epistemic_parameters(),
            "objectives": candle_sys.objective_descriptors(),
            "scenarios": candle_scenarios,
        },
        {
            "system_id": fixing_sys.system_id(),
            "system_title": fixing_sys.system_title(),
            "industry_sector": fixing_sys.industry_sector(),
            "num_dofs": fixing_sys.num_dofs(),
            "fields": fixing_sys.field_descriptors(),
            "design_parameters": fixing_sys.design_parameters(),
            "epistemic_parameters": fixing_sys.epistemic_parameters(),
            "objectives": fixing_sys.objective_descriptors(),
            "scenarios": fixing_scenarios,
        },
        {
            "system_id": drone_sys.system_id(),
            "system_title": drone_sys.system_title(),
            "industry_sector": drone_sys.industry_sector(),
            "num_dofs": drone_sys.num_dofs(),
            "fields": drone_sys.field_descriptors(),
            "design_parameters": drone_sys.design_parameters(),
            "epistemic_parameters": drone_sys.epistemic_parameters(),
            "objectives": drone_sys.objective_descriptors(),
            "scenarios": drone_scenarios,
        },
        {
            "system_id": swirl_sys.system_id(),
            "system_title": swirl_sys.system_title(),
            "industry_sector": swirl_sys.industry_sector(),
            "num_dofs": swirl_sys.num_dofs(),
            "fields": swirl_sys.field_descriptors(),
            "design_parameters": swirl_sys.design_parameters(),
            "epistemic_parameters": swirl_sys.epistemic_parameters(),
            "objectives": swirl_sys.objective_descriptors(),
            "scenarios": swirl_sys.named_scenarios(),
        }
    ]))
}

/// Solve a registered [`CoupledEngineeringSystem`] at the given design vector `design_p`
/// and epistemic parameter vector `epistemic_theta`, returning the converged monolithic state,
/// sparse Adjoint & Tangent sensitivities `dΦ_m / dp_k`, `p10/p50/p90` epistemic uncertainty
/// intervals, conservation audits, causal attribution profiles, and 2D/1D visual fields.
#[wasm_bindgen(js_name = solveCoupledSystem)]
pub fn solve_coupled_system(
    system_id: &str,
    design_p_json: &str,
    epistemic_theta_json: &str,
) -> Result<String, JsValue> {
    use fieldsmith_solve::candle_flame::SolarCandleIgnitionSystem;
    use fieldsmith_solve::coupled_system::{
        CoupledEngineeringSystem, EngineConfig, MonolithicSystemEngine,
        RegenerativeCooledNozzleSystem,
    };
    use fieldsmith_solve::fixings::FastenerFixingSystem;
    use fieldsmith_solve::float_bath::{CffCase, FloatBathCoaterDesignSystem};

    let t0 = clock();
    let design_p: Vec<f64> = serde_json::from_str(design_p_json)
        .map_err(|e| js_err(format!("invalid design_p JSON: {e}")))?;
    let epistemic_theta: Vec<f64> = serde_json::from_str(epistemic_theta_json)
        .map_err(|e| js_err(format!("invalid epistemic_theta JSON: {e}")))?;

    if system_id == "pilkington_float_bath_cvd_coater_v1" {
        let case = CffCase::uk5_reference().map_err(js_err)?;
        let sys = FloatBathCoaterDesignSystem::new(case, 10);
        let p = if design_p.len() == sys.design_parameters().len() {
            design_p
        } else {
            sys.nominal_design_vector()
        };
        let theta = if epistemic_theta.len() == sys.epistemic_parameters().len() {
            epistemic_theta
        } else {
            sys.nominal_epistemic_vector()
        };
        let cfg = EngineConfig {
            dt_s: 3.0,
            num_bdf_steps: 1,
            max_newton_iters: 5,
            newton_tol: 1e-8,
            state_fd_eps: 1e-6,
        };
        let analysis =
            MonolithicSystemEngine::solve_and_analyze(&sys, &cfg, &p, &theta).map_err(js_err)?;
        let obj_descs = sys.objective_descriptors();
        let pass_p50 = analysis.all_constraints_satisfied_p50(&obj_descs);
        let pass_p90 = analysis.all_constraints_satisfied_robust_p90(&obj_descs);
        let visual = sys.extract_visual_fields(&analysis.state, &p, &theta);
        let fsm_3d = sys.build_3d_fsm_from_state(&analysis.state, &p, &theta);
        let wall_ms = clock() - t0;

        to_json(&serde_json::json!({
            "analysis": analysis,
            "constraints_pass_p50": pass_p50,
            "constraints_pass_robust_p90": pass_p90,
            "float_bath_visual": visual,
            "candle_flame_visual": serde_json::Value::Null,
            "fsm_3d": fsm_3d,
            "wall_ms": wall_ms,
        }))
    } else if system_id == "regen_nozzle_h2_v1" {
        let sys = RegenerativeCooledNozzleSystem::default();
        let p = if design_p.len() == sys.design_parameters().len() {
            design_p
        } else {
            sys.nominal_design_vector()
        };
        let theta = if epistemic_theta.len() == sys.epistemic_parameters().len() {
            epistemic_theta
        } else {
            sys.nominal_epistemic_vector()
        };
        let cfg = EngineConfig::default();
        let analysis =
            MonolithicSystemEngine::solve_and_analyze(&sys, &cfg, &p, &theta).map_err(js_err)?;
        let obj_descs = sys.objective_descriptors();
        let pass_p50 = analysis.all_constraints_satisfied_p50(&obj_descs);
        let pass_p90 = analysis.all_constraints_satisfied_robust_p90(&obj_descs);
        let fsm_3d = sys.build_3d_fsm_from_state(&analysis.state, &p, &theta);
        let wall_ms = clock() - t0;

        to_json(&serde_json::json!({
            "analysis": analysis,
            "constraints_pass_p50": pass_p50,
            "constraints_pass_robust_p90": pass_p90,
            "float_bath_visual": serde_json::Value::Null,
            "candle_flame_visual": serde_json::Value::Null,
            "fsm_3d": fsm_3d,
            "wall_ms": wall_ms,
        }))
    } else if system_id == "solar_candle_ignition_v1" {
        let sys = SolarCandleIgnitionSystem;
        let p = if design_p.len() == sys.design_parameters().len() {
            design_p
        } else {
            sys.nominal_design_vector()
        };
        let theta = if epistemic_theta.len() == sys.epistemic_parameters().len() {
            epistemic_theta
        } else {
            sys.nominal_epistemic_vector()
        };
        let cfg = EngineConfig::default();
        let analysis =
            MonolithicSystemEngine::solve_and_analyze(&sys, &cfg, &p, &theta).map_err(js_err)?;
        let obj_descs = sys.objective_descriptors();
        let pass_p50 = analysis.all_constraints_satisfied_p50(&obj_descs);
        let pass_p90 = analysis.all_constraints_satisfied_robust_p90(&obj_descs);
        let visual = sys.extract_visual_fields(&analysis.state, &p, &theta);
        let fsm_3d = sys.build_3d_fsm_from_state(&analysis.state, &p, &theta);
        let wall_ms = clock() - t0;

        to_json(&serde_json::json!({
            "analysis": analysis,
            "constraints_pass_p50": pass_p50,
            "constraints_pass_robust_p90": pass_p90,
            "float_bath_visual": serde_json::Value::Null,
            "candle_flame_visual": visual,
            "fsm_3d": fsm_3d,
            "wall_ms": wall_ms,
        }))
    } else if system_id == "jwst_fastener_fixing_envelope_v1" {
        let sys = FastenerFixingSystem::new();
        let p = if design_p.len() == sys.design_parameters().len() {
            design_p
        } else {
            sys.nominal_design_vector()
        };
        let theta = if epistemic_theta.len() == sys.epistemic_parameters().len() {
            epistemic_theta
        } else {
            sys.nominal_epistemic_vector()
        };
        let cfg = EngineConfig::default();
        let analysis =
            MonolithicSystemEngine::solve_and_analyze(&sys, &cfg, &p, &theta).map_err(js_err)?;
        let obj_descs = sys.objective_descriptors();
        let pass_p50 = analysis.all_constraints_satisfied_p50(&obj_descs);
        let pass_p90 = analysis.all_constraints_satisfied_robust_p90(&obj_descs);
        let fsm_3d = sys.build_3d_fsm_from_state(&analysis.state, &p, &theta);
        let wall_ms = clock() - t0;

        to_json(&serde_json::json!({
            "analysis": analysis,
            "constraints_pass_p50": pass_p50,
            "constraints_pass_robust_p90": pass_p90,
            "float_bath_visual": serde_json::Value::Null,
            "candle_flame_visual": serde_json::Value::Null,
            "fsm_3d": fsm_3d,
            "wall_ms": wall_ms,
        }))
    } else if system_id == "deadcat_4in_gemini_antenna_v1" {
        use fieldsmith_solve::antenna::{analyze_drone_antenna, DeadCatGeminiAntennaSystem};
        let sys = DeadCatGeminiAntennaSystem::new();
        let p = if design_p.len() == sys.design_parameters().len() {
            design_p
        } else {
            sys.nominal_design_vector()
        };
        let theta = if epistemic_theta.len() == sys.epistemic_parameters().len() {
            epistemic_theta
        } else {
            sys.nominal_epistemic_vector()
        };
        let cfg = EngineConfig::default();
        let analysis =
            MonolithicSystemEngine::solve_and_analyze(&sys, &cfg, &p, &theta).map_err(js_err)?;
        let obj_descs = sys.objective_descriptors();
        let pass_p50 = analysis.all_constraints_satisfied_p50(&obj_descs);
        let pass_p90 = analysis.all_constraints_satisfied_robust_p90(&obj_descs);
        let spec = sys.spec_from_params(&p, &theta);
        let vna_report = analyze_drone_antenna(&spec);
        let fsm_3d = sys.build_3d_fsm(&p);
        let wall_ms = clock() - t0;

        to_json(&serde_json::json!({
            "analysis": analysis,
            "constraints_pass_p50": pass_p50,
            "constraints_pass_robust_p90": pass_p90,
            "float_bath_visual": serde_json::Value::Null,
            "candle_flame_visual": serde_json::Value::Null,
            "drone_antenna_vna": vna_report,
            "fsm_3d": fsm_3d,
            "wall_ms": wall_ms,
        }))
    } else if system_id == "annular_swirl_spray_combustor_v1" {
        use fieldsmith_solve::coupled_system::{
            solve_annular_swirl_spray_combustor, AnnularSwirlSprayCombustorSystem,
            SwirlSprayCombustorParams,
        };
        let sys = AnnularSwirlSprayCombustorSystem::default();
        let p = if design_p.len() == sys.design_parameters().len() {
            design_p
        } else {
            sys.nominal_design_vector()
        };
        let theta = if epistemic_theta.len() == sys.epistemic_parameters().len() {
            epistemic_theta
        } else {
            sys.nominal_epistemic_vector()
        };
        let cfg = EngineConfig::default();
        let analysis =
            MonolithicSystemEngine::solve_and_analyze(&sys, &cfg, &p, &theta).map_err(js_err)?;
        let obj_descs = sys.objective_descriptors();
        let pass_p50 = analysis.all_constraints_satisfied_p50(&obj_descs);
        let pass_p90 = analysis.all_constraints_satisfied_robust_p90(&obj_descs);
        let swirl_report = solve_annular_swirl_spray_combustor(
            &SwirlSprayCombustorParams::from_vectors(&p, &theta),
        );
        let fsm_3d = sys.build_3d_fsm_from_state(&analysis.state, &p, &theta);
        let wall_ms = clock() - t0;

        to_json(&serde_json::json!({
            "analysis": analysis,
            "constraints_pass_p50": pass_p50,
            "constraints_pass_robust_p90": pass_p90,
            "float_bath_visual": serde_json::Value::Null,
            "candle_flame_visual": serde_json::Value::Null,
            "swirl_combustor": swirl_report,
            "fsm_3d": fsm_3d,
            "wall_ms": wall_ms,
        }))
    } else {
        Err(js_err(format!("unknown coupled system_id: {system_id}")))
    }
}

/// Inspect and compile the declarative `system <id> { ... }` block on `doc_json`, returning
/// a `CoupledSystemSummary` JSON object (`is_declarative_doc_system: true`), or `"null"` when
/// `doc_json` carries no `system_block`.
#[wasm_bindgen(js_name = describeDocCoupledSystem)]
pub fn describe_doc_coupled_system(doc_json: &str) -> Result<String, JsValue> {
    use fieldsmith_core::declarative_system::DeclarativeCoupledSystem;
    use fieldsmith_solve::coupled_system::CoupledEngineeringSystem;

    let doc: Document = serde_json::from_str(doc_json)
        .map_err(|e| js_err(format!("invalid Document JSON: {e}")))?;
    if doc.system_block.is_none() {
        return Ok("null".to_string());
    }
    let sys = DeclarativeCoupledSystem::from_document(&doc).map_err(js_err)?;
    to_json(&serde_json::json!({
        "system_id": sys.system_id(),
        "system_title": sys.system_title(),
        "industry_sector": sys.industry_sector(),
        "num_dofs": sys.num_dofs(),
        "is_declarative_doc_system": true,
        "fields": sys.field_descriptors(),
        "design_parameters": sys.design_parameters(),
        "epistemic_parameters": sys.epistemic_parameters(),
        "objectives": sys.objective_descriptors(),
        "scenarios": sys.named_scenarios(),
    }))
}

/// Solve the declarative `system <id> { ... }` block on `doc_json` with Dual-Number AD,
/// sparse Adjoint & Tangent sensitivities, FOSM `p10/p50/p90` uncertainty intervals,
/// conservation audits, 1D station profiles (`declarative_visual`), and 3D `.fsm` BC projection (`fsm_3d`).
#[wasm_bindgen(js_name = solveDocCoupledSystem)]
pub fn solve_doc_coupled_system(
    doc_json: &str,
    design_p_json: &str,
    epistemic_theta_json: &str,
) -> Result<String, JsValue> {
    use fieldsmith_core::declarative_system::DeclarativeCoupledSystem;
    use fieldsmith_solve::coupled_system::{CoupledEngineeringSystem, MonolithicSystemEngine};

    let t0 = clock();
    let doc: Document = serde_json::from_str(doc_json)
        .map_err(|e| js_err(format!("invalid Document JSON: {e}")))?;
    let design_p: Vec<f64> = serde_json::from_str(design_p_json)
        .map_err(|e| js_err(format!("invalid design_p JSON: {e}")))?;
    let epistemic_theta: Vec<f64> = serde_json::from_str(epistemic_theta_json)
        .map_err(|e| js_err(format!("invalid epistemic_theta JSON: {e}")))?;

    let sys = DeclarativeCoupledSystem::from_document(&doc).map_err(js_err)?;
    let p = if design_p.len() == sys.design_parameters().len() {
        design_p
    } else {
        sys.nominal_design_vector()
    };
    let theta = if epistemic_theta.len() == sys.epistemic_parameters().len() {
        epistemic_theta
    } else {
        sys.nominal_epistemic_vector()
    };
    let cfg = sys.engine_config();
    let analysis =
        MonolithicSystemEngine::solve_and_analyze(&sys, &cfg, &p, &theta).map_err(js_err)?;
    let obj_descs = sys.objective_descriptors();
    let pass_p50 = analysis.all_constraints_satisfied_p50(&obj_descs);
    let pass_p90 = analysis.all_constraints_satisfied_robust_p90(&obj_descs);
    let decl_vis = sys.extract_visual_fields(&analysis.state, &p, &theta);
    let fsm_3d = sys.build_3d_fsm_from_state(&analysis.state, &p, &theta);
    let wall_ms = clock() - t0;

    to_json(&serde_json::json!({
        "analysis": analysis,
        "constraints_pass_p50": pass_p50,
        "constraints_pass_robust_p90": pass_p90,
        "declarative_visual": decl_vis,
        "float_bath_visual": serde_json::Value::Null,
        "candle_flame_visual": serde_json::Value::Null,
        "fsm_3d": fsm_3d,
        "wall_ms": wall_ms,
    }))
}

/// Evaluate the 4-inch DeadCat FPV Drone + Gemini Dual-Band (`900 MHz` + `2.4 GHz`) Antenna
/// VNA sweep (`S11`, `S21`, `VSWR`, Smith Chart `Gamma(f)`, radiation efficiency `eta_rad`)
/// and 3D radiation lobes (`G(theta, phi)`).
#[wasm_bindgen(js_name = solveDroneAntennaVna)]
pub fn solve_drone_antenna_vna(spec_json: &str) -> Result<String, JsValue> {
    use fieldsmith_solve::antenna::{
        analyze_drone_antenna, build_deadcat_drone_fsm, DroneAntennaDesignSpec,
    };
    let spec: DroneAntennaDesignSpec = if spec_json.trim().is_empty() {
        DroneAntennaDesignSpec::default()
    } else {
        serde_json::from_str(spec_json)
            .map_err(|e| js_err(format!("invalid DroneAntennaDesignSpec JSON: {e}")))?
    };
    let report = analyze_drone_antenna(&spec);
    let fsm_3d = build_deadcat_drone_fsm(&spec);
    to_json(&serde_json::json!({
        "report": report,
        "fsm_3d": fsm_3d,
    }))
}

/// Optimise the 4-inch DeadCat FPV Drone + Gemini Dual-Band Antenna geometry and L-network
/// impedance matching, returning the initial vs. optimised VNA/Smith/Lobe report and 3D `.fsm`.
#[wasm_bindgen(js_name = optimiseDroneAntennaVna)]
pub fn optimise_drone_antenna_vna(spec_json: &str, max_iters: usize) -> Result<String, JsValue> {
    use fieldsmith_solve::antenna::{optimise_drone_antenna, DroneAntennaDesignSpec};
    let spec: DroneAntennaDesignSpec = if spec_json.trim().is_empty() {
        DroneAntennaDesignSpec::unoptimised_tucked_preset()
    } else {
        serde_json::from_str(spec_json)
            .map_err(|e| js_err(format!("invalid DroneAntennaDesignSpec JSON: {e}")))?
    };
    let result = optimise_drone_antenna(&spec, max_iters.clamp(1, 25));
    to_json(&result)
}

/// Export a 4-inch DeadCat FPV Drone + Gemini Dual-Band Antenna VNA sweep as an
/// industry-standard Touchstone `.s2p` file (`VISION.md §5.2 Pillar IV.4`).
#[wasm_bindgen(js_name = exportDroneTouchstoneS2p)]
pub fn export_drone_touchstone_s2p(spec_json: &str) -> Result<String, JsValue> {
    use fieldsmith_solve::antenna::{
        analyze_drone_antenna, format_touchstone_s2p, DroneAntennaDesignSpec,
    };
    let spec: DroneAntennaDesignSpec = if spec_json.trim().is_empty() {
        DroneAntennaDesignSpec::default()
    } else {
        serde_json::from_str(spec_json)
            .map_err(|e| js_err(format!("invalid DroneAntennaDesignSpec JSON: {e}")))?
    };
    let report = analyze_drone_antenna(&spec);
    Ok(format_touchstone_s2p(&report))
}

/// Parse an industry-standard Touchstone `.s1p` or `.s2p` bench VNA trace into
/// `VnaSamplePoint` rows for overlay on the 50 Ω Smith Chart (`VISION.md §5.2 Pillar IV.4`).
#[wasm_bindgen(js_name = parseTouchstoneVna)]
pub fn parse_touchstone_vna_wasm(touchstone_text: &str) -> Result<String, JsValue> {
    use fieldsmith_solve::antenna::parse_touchstone_vna;
    let pts = parse_touchstone_vna(touchstone_text).map_err(js_err)?;
    to_json(&pts)
}

/// Default machine plant (Ian's as-built home-made Duet gantry, the V80 spec) as JSON, for the
/// Machine Twin workbench setup view / deep-link preset.
#[wasm_bindgen(js_name = machineTwinDefaultPlant)]
pub fn machine_twin_default_plant() -> Result<String, JsValue> {
    to_json(&fieldsmith_solve::machine::duet_home_made())
}

/// Preset-specific `{ plant, tool, cutting }` bundle as JSON for the Machine Twin workbench so
/// `?machine-twin=exokey-clamp` preserves the V80/V81 defaults while `?machine-twin=duet-6061-surfacing`
/// and `?machine-twin=duet-6061-finish` load the verified 2026-11-25 300×320×100 mm / HTCNC 4.0 kW /
/// ⌀ 8×60 mm 3-flute DLC parameters from the shared Rust engine.
#[wasm_bindgen(js_name = machineTwinPresetConfig)]
pub fn machine_twin_preset_config(preset_id: &str) -> Result<String, JsValue> {
    use fieldsmith_solve::machine::{
        duet_6061_finish_cutting, duet_6061_surfacing_cutting, duet_6061_surfacing_tool,
        duet_home_made, duet_home_made_calibrated, Cutting, ToolModel,
    };
    let (plant, tool, cutting) = match preset_id.trim() {
        "duet-6061-surfacing" | "duet_6061_surfacing" => (
            duet_home_made_calibrated(),
            duet_6061_surfacing_tool(),
            duet_6061_surfacing_cutting(),
        ),
        "duet-6061-finish" | "duet_6061_finish" => (
            duet_home_made_calibrated(),
            duet_6061_surfacing_tool(),
            duet_6061_finish_cutting(),
        ),
        _ => (duet_home_made(), ToolModel::default(), Cutting::default()),
    };
    to_json(&serde_json::json!({
        "plant": plant,
        "tool": tool,
        "cutting": cutting,
    }))
}

/// Solve the Machine Twin: a machine plant + tool + cutting params + toolpath G-code → position-
/// dependent compliance map, estimated modes, per-point deflection field, pre-compensated G-code,
/// and residual stats. `model_error_frac` is the compensation-model calibration uncertainty (e.g.
/// 0.15) so the residual is model-accuracy-limited (honest simulation). Reusable for ANY machine
/// spec / toolpath (docs/design/cnc-machine-twin.md).
#[wasm_bindgen(js_name = solveMachineTwin)]
#[allow(clippy::too_many_arguments)]
pub fn solve_machine_twin(
    plant_json: &str,
    tool_json: &str,
    cutting_json: &str,
    gcode_text: &str,
    model_error_frac: f64,
    map_nx: usize,
    map_ny: usize,
    thermal_json: &str,
) -> Result<String, JsValue> {
    use fieldsmith_solve::machine::{compensate, Cutting, MachinePlant, ThermalState, ToolModel};
    let plant: MachinePlant = serde_json::from_str(plant_json)
        .map_err(|e| js_err(format!("invalid MachinePlant JSON: {e}")))?;
    let tool: ToolModel = serde_json::from_str(tool_json)
        .map_err(|e| js_err(format!("invalid ToolModel JSON: {e}")))?;
    let cutting: Cutting = serde_json::from_str(cutting_json)
        .map_err(|e| js_err(format!("invalid Cutting JSON: {e}")))?;
    let thermal: Option<ThermalState> = if thermal_json.trim().is_empty() {
        None
    } else {
        Some(
            serde_json::from_str(thermal_json)
                .map_err(|e| js_err(format!("invalid ThermalState JSON: {e}")))?,
        )
    };
    let result = compensate(
        &plant,
        &tool,
        &cutting,
        gcode_text,
        model_error_frac,
        map_nx,
        map_ny,
        thermal.as_ref(),
    );
    to_json(&result)
}

/// Compare a simulated dual-band antenna VNA report against an imported bench Touchstone
/// (`.s1p`/`.s2p`) trace: per-band return loss / VSWR / impedance at target plus RMS `S₁₁`/`Γ`
/// error over the overlapping sweep (the compare half of the T16 import → anchor → compare flow).
#[wasm_bindgen(js_name = compareVnaTraces)]
pub fn compare_vna_traces_wasm(spec_json: &str, touchstone_text: &str) -> Result<String, JsValue> {
    use fieldsmith_solve::antenna::{
        analyze_drone_antenna, compare_vna_traces, parse_touchstone_vna, DroneAntennaDesignSpec,
    };
    let spec: DroneAntennaDesignSpec = if spec_json.trim().is_empty() {
        DroneAntennaDesignSpec::default()
    } else {
        serde_json::from_str(spec_json)
            .map_err(|e| js_err(format!("invalid DroneAntennaDesignSpec JSON: {e}")))?
    };
    let meas = parse_touchstone_vna(touchstone_text).map_err(js_err)?;
    let sim = analyze_drone_antenna(&spec);
    to_json(&compare_vna_traces(&sim, &meas))
}

/// Anchor the dual-band antenna model to an imported bench Touchstone trace by trimming the dipole
/// arm lengths onto the measured resonances and re-synthesising the L-network, returning the
/// before/after comparison (the T16 import → anchor → compare workbench flow). The trace may be a
/// real VNA measurement or a clearly-labelled synthetic reference; the engine does not distinguish.
#[wasm_bindgen(js_name = anchorDroneAntennaVna)]
pub fn anchor_drone_antenna_vna_wasm(
    spec_json: &str,
    touchstone_text: &str,
    max_iters: usize,
) -> Result<String, JsValue> {
    use fieldsmith_solve::antenna::{
        anchor_drone_antenna_to_trace, parse_touchstone_vna, DroneAntennaDesignSpec,
    };
    let spec: DroneAntennaDesignSpec = if spec_json.trim().is_empty() {
        DroneAntennaDesignSpec::default()
    } else {
        serde_json::from_str(spec_json)
            .map_err(|e| js_err(format!("invalid DroneAntennaDesignSpec JSON: {e}")))?
    };
    let meas = parse_touchstone_vna(touchstone_text).map_err(js_err)?;
    to_json(&anchor_drone_antenna_to_trace(&spec, &meas, max_iters))
}

/// Evaluate the 3D Multi-Regime Free-Surface & Capillary Fluid Simulation Suite:
/// Automatically switches/blends between:
/// - Regime I: Boussinesq–Peregrine (1967) Dispersive Potential Wave (`peregrine_potential`),
/// - Regime II: Divergence-Free SPH (`DFSPH`, Bender & Koschier 2017) Plunging Jet & FSI (`inertial_dfsph`),
/// - Regime III: MLS-Curvature CSF + Akinci Cohesion + Hinze Bubble + Young–Dupré SDF Wetting (`capillary_mls_sph`),
/// - Regime IV: Implicit Stokes–Trouton Visco-Capillary (`implicit_stokes_visco_capillary`, $Oh \gg 1, Re \ll 1$)
///   for **1100 °C Float-Bath Spout-Lip Pour & Reverse-Flow Heel to Ribbon Knurl**.
#[wasm_bindgen(js_name = solveFreeSurfaceSph)]
pub fn solve_free_surface_sph_wasm(spec_json: &str) -> Result<String, JsValue> {
    use fieldsmith_solve::sph_surface_tension::{
        build_sph_fsi_3d_fsm, solve_free_surface_sph, SphFluidSpec,
    };
    let t0 = clock();
    let spec: SphFluidSpec = if spec_json.trim().is_empty() {
        SphFluidSpec::default()
    } else {
        serde_json::from_str(spec_json)
            .map_err(|e| js_err(format!("invalid SphFluidSpec JSON: {e}")))?
    };
    let report = solve_free_surface_sph(&spec);
    let fsm_3d = build_sph_fsi_3d_fsm(&report);
    let wall_ms = clock() - t0;
    to_json(&serde_json::json!({
        "report": report,
        "fsm_3d": fsm_3d,
        "wall_ms": wall_ms,
    }))
}

/// Execute the 8 canonical Gerris Flow Solver (`gerris-stable/test/`) analytic verification
/// benchmarks (`G1` spurious, `G2` capwave, `G3` oscillation, `G4` plateau, `G5` poiseuille,
/// `G6` couette, `G7` reynolds, `G8` parabola).
#[wasm_bindgen(js_name = runGerrisTestSuite)]
pub fn run_gerris_test_suite(
    grid_n: Option<usize>,
    laplace_number: Option<f64>,
) -> Result<String, JsValue> {
    use fieldsmith_solve::sph_surface_tension::run_gerris_analytic_test_suite_with_params;
    let suite = run_gerris_analytic_test_suite_with_params(
        grid_n.unwrap_or(64),
        laplace_number.unwrap_or(12000.0),
    );
    to_json(&suite)
}

/// Alias with explicit `runGerrisTestSuiteWasm` JS binding name.
#[wasm_bindgen(js_name = runGerrisTestSuiteWasm)]
pub fn run_gerris_test_suite_wasm(
    grid_n: Option<usize>,
    laplace_number: Option<f64>,
) -> Result<String, JsValue> {
    run_gerris_test_suite(grid_n, laplace_number)
}

/// Execute the **Spurious Capillary Eddies & Surface-Tension Geometry Approximation Benchmark**
/// across all 5 canonical curvature approximation schemes (`voxel_staircase_csf`, `kernel_color_csf`,
/// `monge_parabolic_mls`, `height_function_vof`, `pratt_quadric_mls`), returning the measured
/// curvature variance $\sigma^*_\kappa$, curl vorticity source, parasitic Capillary number $Ca_{\max}$,
/// eddy kinetic energy $E_{\text{eddy}}$, log-log convergence curves, and the 2D equatorial
/// 8-vortex velocity & vorticity field.
#[wasm_bindgen(js_name = runSpuriousEddyBenchmark)]
pub fn run_spurious_eddy_benchmark_wasm(spec_json: &str) -> Result<String, JsValue> {
    use fieldsmith_solve::sph_surface_tension::{
        run_spurious_eddy_geometry_benchmark, SpuriousEddyBenchmarkSpec,
    };
    let spec: SpuriousEddyBenchmarkSpec = if spec_json.trim().is_empty() {
        SpuriousEddyBenchmarkSpec::default()
    } else {
        serde_json::from_str(spec_json)
            .map_err(|e| js_err(format!("invalid SpuriousEddyBenchmarkSpec JSON: {e}")))?
    };
    let report = run_spurious_eddy_geometry_benchmark(&spec);
    to_json(&report)
}

fn doc_from_json_or_fsm(input: &str) -> Result<Document, JsValue> {
    let trimmed = input.trim_start();
    if trimmed.starts_with('{') {
        doc_from(trimmed)
    } else {
        fsm::parse(input).map_err(|e| js_err(format!("line {}: {}", e.line, e.message)))
    }
}

/// Evaluate all `assert` / `# @assert:` engineering contracts on a `.fsm` or JSON `Document`.
#[wasm_bindgen(js_name = verifyFsmContracts)]
pub fn verify_fsm_contracts(doc_or_fsm: &str, dofs: Option<usize>) -> Result<String, JsValue> {
    use fieldsmith_core::contracts::verify_document;
    let doc = doc_from_json_or_fsm(doc_or_fsm)?;
    let raw_fsm = if doc_or_fsm.trim_start().starts_with('{') {
        None
    } else {
        Some(doc_or_fsm)
    };
    let res = match dofs {
        Some(n) => Resolution::Dofs(n.max(1500)),
        None => doc
            .solve
            .size
            .map(Resolution::Size)
            .unwrap_or(Resolution::Dofs(25_000)),
    };
    let (_analysis, _graded, report) =
        verify_document(&doc, raw_fsm, res, clock).map_err(js_err)?;
    to_json(&report)
}

/// Compute 3D P2 parameter sensitivities (`dC/dp`, `dm/dp`, `du_max/dp`, `dsigma_vM/dp`
/// and dimensionless elasticities) across `params_json` (a JSON array of param names, or
/// empty/`[]` for all non-derived `let` variables).
#[wasm_bindgen(js_name = computeFsmSensitivities)]
pub fn compute_fsm_sensitivities(
    doc_or_fsm: &str,
    params_json: Option<String>,
    dofs: Option<usize>,
) -> Result<String, JsValue> {
    use fieldsmith_core::sensitivity::compute_sensitivities;
    let doc = doc_from_json_or_fsm(doc_or_fsm)?;
    let params: Vec<String> = match params_json.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => serde_json::from_str(s)
            .map_err(|e| js_err(format!("invalid params JSON array: {e}")))?,
        _ => Vec::new(),
    };
    let res = match dofs {
        Some(n) => Resolution::Dofs(n.max(1500)),
        None => doc
            .solve
            .size
            .map(Resolution::Size)
            .unwrap_or(Resolution::Dofs(15_000)),
    };
    let report = compute_sensitivities(&doc, &params, res, clock).map_err(js_err)?;
    to_json(&report)
}

/// Contract-constrained 3D continuum & coupled 0D/1D+3D parameter optimiser (`optimise`):
/// minimises `spec.objective` (`mass_g` default) subject to all `.fsm` `assert` contracts and
/// returns `{"report": OptimisationReport, "doc": best_doc}`.
#[wasm_bindgen(js_name = optimiseFsmDocument)]
pub fn optimise_fsm_document_wasm(
    doc_or_fsm: &str,
    spec_json: Option<String>,
) -> Result<String, JsValue> {
    use fieldsmith_core::optimise::{optimise_document, OptimiseSpec};
    let doc = doc_from_json_or_fsm(doc_or_fsm)?;
    let raw_fsm = if doc_or_fsm.trim_start().starts_with('{') {
        None
    } else {
        Some(doc_or_fsm)
    };
    let spec: OptimiseSpec = match spec_json.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => serde_json::from_str(s)
            .map_err(|e| js_err(format!("invalid OptimiseSpec JSON: {e}")))?,
        _ => OptimiseSpec::default(),
    };
    let (best_doc, report) = optimise_document(&doc, raw_fsm, &spec, clock).map_err(js_err)?;
    to_json(&serde_json::json!({
        "report": report,
        "doc": best_doc,
    }))
}

/// `O(1)`-solve 3D continuum epistemic uncertainty quantification (`uq`):
/// propagates `doc.uncertainties` + `system` `epistemic` closures through the 3D discrete adjoint
/// and returns `UqReport` (`p10`, `p50`, `p90`, `std_dev`, ranked `variance_share` contributors).
#[wasm_bindgen(js_name = computeFsmUq)]
pub fn compute_fsm_uq_wasm(doc_or_fsm: &str, spec_json: Option<String>) -> Result<String, JsValue> {
    use fieldsmith_core::uq::{compute_uq, UqSpec};
    let doc = doc_from_json_or_fsm(doc_or_fsm)?;
    let mut spec: UqSpec = match spec_json.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => {
            serde_json::from_str(s).map_err(|e| js_err(format!("invalid UqSpec JSON: {e}")))?
        }
        _ => UqSpec::default(),
    };
    if spec.dofs.is_none() && spec.h.is_none() && doc.solve.size.is_none() {
        spec.dofs = Some(8_000);
    }
    let report = compute_uq(&doc, &spec, clock).map_err(js_err)?;
    to_json(&report)
}

/// Adjoint Gauss–Newton / Levenberg–Marquardt Bayesian MAP calibration (`calibrate`):
/// fuses `doc.observations` (or `spec.observations`) with `doc.uncertainties` + `system` `epistemic`
/// priors and returns `{"report": CalibrationReport, "doc": posterior_doc}`.
#[wasm_bindgen(js_name = calibrateFsmDocument)]
pub fn calibrate_fsm_document_wasm(
    doc_or_fsm: &str,
    spec_json: Option<String>,
) -> Result<String, JsValue> {
    use fieldsmith_core::calibrate::{calibrate_document, CalibrateSpec};
    let doc = doc_from_json_or_fsm(doc_or_fsm)?;
    let mut spec: CalibrateSpec = match spec_json.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => serde_json::from_str(s)
            .map_err(|e| js_err(format!("invalid CalibrateSpec JSON: {e}")))?,
        _ => CalibrateSpec::default(),
    };
    if spec.dofs.is_none() && spec.h.is_none() && doc.solve.size.is_none() {
        spec.dofs = Some(8_000);
    }
    let (report, posterior_doc) = calibrate_document(&doc, &spec, clock).map_err(js_err)?;
    to_json(&serde_json::json!({
        "report": report,
        "doc": posterior_doc,
    }))
}

/// Extract 2D flow cross-sections (`A(s)`, wetted perimeter `P_w(s)`, hydraulic diameter `D_h(s)`)
/// directly from a `.fsm` or JSON `Document` SDF along `axis`, march 1D Darcy–Weisbach +
/// Gnielinski convective heat transfer, and optionally bind `Convection` / `Pressure` BCs onto
/// `bind_region` (returning both `report` and updated `doc` when bound).
#[wasm_bindgen(js_name = analyzeFsmChannel)]
pub fn analyze_fsm_channel_wasm(doc_or_fsm: &str, spec_json: &str) -> Result<String, JsValue> {
    use fieldsmith_core::channel::{
        analyze_sdf_channel, bind_channel_bcs_to_region, solve_coupled_channel_3d_fixed_point,
        ChannelFlowSpec,
    };
    #[derive(serde::Deserialize, Default)]
    struct WasmChannelReq {
        #[serde(flatten)]
        spec: ChannelFlowSpec,
        #[serde(default)]
        bind_region: Option<String>,
        #[serde(default)]
        thermal_case: Option<String>,
        #[serde(default)]
        pressure_case: Option<String>,
        #[serde(default)]
        fixed_point: bool,
        #[serde(default)]
        tol_c: Option<f64>,
        #[serde(default)]
        max_iters: Option<usize>,
        #[serde(default)]
        compliance_feedback: bool,
        #[serde(default)]
        dofs: Option<usize>,
        #[serde(default)]
        persist_channel: bool,
    }

    let mut doc = doc_from_json_or_fsm(doc_or_fsm)?;
    let req: WasmChannelReq = if spec_json.trim().is_empty() {
        WasmChannelReq::default()
    } else {
        serde_json::from_str(spec_json)
            .map_err(|e| js_err(format!("invalid ChannelFlowSpec JSON: {e}")))?
    };

    if req.fixed_point {
        let region = req
            .bind_region
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| doc.channel.as_ref().map(|c| c.region.clone()))
            .ok_or_else(|| js_err("fixed_point=true requires a target surface region"))?;
        let ch_spec = fieldsmith_doc::ChannelCouplingSpec {
            region: region.clone(),
            axis: req.spec.axis.as_str().to_string(),
            mode: req.spec.passage_mode.as_str().to_string(),
            node_id: req.spec.node_id.clone(),
            stations: req.spec.stations,
            span: req.spec.span_mm,
            slice_h: req.spec.slice_h_mm,
            mdot: req.spec.mass_flow_kg_s,
            density: req.spec.density_kg_m3,
            viscosity: req.spec.viscosity_pa_s,
            conductivity: req.spec.conductivity_w_m_k,
            cp: req.spec.cp_j_kg_k,
            roughness: req.spec.roughness_mm,
            pin: req.spec.inlet_pressure_mpa,
            tin: req.spec.inlet_temp_c,
            twall: req.spec.wall_temp_c,
            thermal_case: req
                .thermal_case
                .unwrap_or_else(|| "Channel Thermal".to_string()),
            pressure_case: req.pressure_case,
            fixed_point: true,
            tol: req.tol_c.unwrap_or(0.05),
            max_iters: req.max_iters.unwrap_or(12),
            compliance_feedback: req.compliance_feedback,
        };
        let had_channel = doc.channel.is_some();
        let (mut solved_doc, analysis) = solve_coupled_channel_3d_fixed_point(
            &doc,
            &ch_spec,
            Resolution::Dofs(req.dofs.unwrap_or(12_000)),
            clock,
        )
        .map_err(js_err)?;
        if !req.persist_channel && !had_channel {
            solved_doc.channel = None;
        }
        let fp = analysis
            .channel
            .ok_or_else(|| js_err("missing coupled channel result"))?;
        return to_json(&serde_json::json!({
            "report": &fp.profile,
            "bound_region": region,
            "fixed_point": &fp,
            "doc": solved_doc,
        }));
    }

    let report = analyze_sdf_channel(&doc, &req.spec).map_err(js_err)?;
    let bound = if let Some(ref reg_id) = req.bind_region {
        let reg_trimmed = reg_id.trim();
        if !reg_trimmed.is_empty() {
            bind_channel_bcs_to_region(
                &mut doc,
                &report,
                reg_trimmed,
                req.thermal_case.as_deref().unwrap_or("Channel Thermal"),
                req.pressure_case.as_deref(),
            )
            .map_err(js_err)?;
            Some(reg_trimmed.to_string())
        } else {
            None
        }
    } else {
        None
    };

    to_json(&serde_json::json!({
        "report": report,
        "bound_region": bound,
        "doc": if bound.is_some() { Some(&doc) } else { None },
    }))
}

/// Return the canonical list of built-in 2D parametric sketch templates (`SketchPresetMeta`).
#[wasm_bindgen(js_name = sketchPresets)]
pub fn sketch_presets_wasm() -> Result<String, JsValue> {
    to_json(&fieldsmith_doc::sketch::list_sketch_presets())
}

/// Solve a 2D `ParametricSketch` against the `let` parameters in `doc_json` using the
/// authoritative Rust Levenberg–Marquardt + homotopy + column-pivoted QR solver.
#[wasm_bindgen(js_name = solveSketch)]
pub fn solve_sketch_wasm(sketch_json: &str, doc_json: &str) -> Result<String, JsValue> {
    let mut sk: fieldsmith_doc::sketch::ParametricSketch = serde_json::from_str(sketch_json)
        .map_err(|e| js_err(format!("invalid ParametricSketch JSON: {e}")))?;
    let lets: Vec<(String, f64)> = if doc_json.trim().is_empty() {
        Vec::new()
    } else {
        serde_json::from_str::<Document>(doc_json)
            .ok()
            .map(|d| d.lets.iter().map(|l| (l.name.clone(), l.value)).collect())
            .unwrap_or_default()
    };
    let report = fieldsmith_doc::sketch::solve_sketch(&mut sk, &lets).map_err(js_err)?;
    to_json(&report)
}

/// Expand one `SketchMacro` (or JSON array of `SketchMacro`s) into `sketch_json` and return
/// the updated `ParametricSketch` JSON.
#[wasm_bindgen(js_name = expandSketchMacro)]
pub fn expand_sketch_macro_wasm(sketch_json: &str, macro_json: &str) -> Result<String, JsValue> {
    use fieldsmith_doc::sketch::{ParametricSketch, SketchMacro};
    let mut sk: ParametricSketch = serde_json::from_str(sketch_json)
        .map_err(|e| js_err(format!("invalid ParametricSketch JSON: {e}")))?;
    let trimmed = macro_json.trim();
    if trimmed.starts_with('[') {
        let macs: Vec<SketchMacro> = serde_json::from_str(trimmed)
            .map_err(|e| js_err(format!("invalid SketchMacro[] JSON: {e}")))?;
        sk.macros.extend(macs);
    } else {
        let mac: SketchMacro = serde_json::from_str(trimmed)
            .map_err(|e| js_err(format!("invalid SketchMacro JSON: {e}")))?;
        sk.macros.push(mac);
    }
    sk.expand_macros().map_err(js_err)?;
    to_json(&sk)
}

/// Re-solve all persistent `doc.sketches` and update bound 3D `doc.sketch_features` nodes
/// against current `doc.lets` and host geometry.
#[wasm_bindgen(js_name = syncSketchFeatures)]
pub fn sync_sketch_features_wasm(doc_json: &str) -> Result<String, JsValue> {
    let mut doc = doc_from(doc_json)?;
    fieldsmith_doc::sketch::sync_sketch_features(&mut doc).map_err(js_err)?;
    to_json(&doc)
}

/// Apply one authoritative `DocCommand` mutation to `doc_json` and return `{"doc", "outcome"}`.
#[wasm_bindgen(js_name = applyDocCommand)]
pub fn apply_doc_command_wasm(doc_json: &str, cmd_json: &str) -> Result<String, JsValue> {
    use fieldsmith_doc::command::{apply_doc_command, DocCommand};
    let mut doc = doc_from(doc_json)?;
    let cmd: DocCommand = serde_json::from_str(cmd_json)
        .map_err(|e| js_err(format!("invalid DocCommand JSON: {e}")))?;
    let outcome = apply_doc_command(&mut doc, cmd).map_err(js_err)?;
    to_json(&serde_json::json!({
        "doc": doc,
        "outcome": outcome,
    }))
}

/// Evaluate the first-principles fastener torque & VDI 2230 holdable-forces envelope (`fixings.rs`).
#[wasm_bindgen(js_name = evaluateFixingEnvelope)]
pub fn evaluate_fixing_envelope_wasm(doc_json: &str, input_json: &str) -> Result<String, JsValue> {
    use fieldsmith_doc::fixings::{evaluate_fixing_torque_envelope_with_doc, FixingEnvelopeInput};
    let doc_opt = if doc_json.trim().is_empty() {
        None
    } else {
        serde_json::from_str::<Document>(doc_json).ok()
    };
    let inp: FixingEnvelopeInput = serde_json::from_str(input_json)
        .map_err(|e| js_err(format!("invalid FixingEnvelopeInput JSON: {e}")))?;
    let rep = evaluate_fixing_torque_envelope_with_doc(doc_opt.as_ref(), &inp);
    to_json(&rep)
}

/// Fit 2-parameter Weibull + Log-Normal failure distributions (`fixings.rs`).
#[wasm_bindgen(js_name = fitFixingFailureDistribution)]
pub fn fit_fixing_failure_distribution_wasm(
    samples_json: &str,
    target_pf: f64,
) -> Result<String, JsValue> {
    use fieldsmith_doc::fixings::{fit_failure_distribution, FailureSampleRow};
    let samples: Vec<FailureSampleRow> = serde_json::from_str(samples_json)
        .map_err(|e| js_err(format!("invalid FailureSampleRow[] JSON: {e}")))?;
    let fit = fit_failure_distribution(&samples, target_pf);
    to_json(&fit)
}

/// Evaluate VDI 2251 tapered cantilever snap-fit mechanics (`fixings.rs`).
#[wasm_bindgen(js_name = evaluateFixingSnapFit)]
pub fn evaluate_fixing_snap_fit_wasm(
    doc_json: &str,
    nominal_d_mm: f64,
    engagement_length_mm: f64,
    substrate_material: &str,
    mu_joint: f64,
) -> Result<String, JsValue> {
    use fieldsmith_doc::fixings::evaluate_snap_fit_mechanics;
    let doc_opt = if doc_json.trim().is_empty() {
        None
    } else {
        serde_json::from_str::<Document>(doc_json).ok()
    };
    let rep = evaluate_snap_fit_mechanics(
        doc_opt.as_ref(),
        nominal_d_mm,
        engagement_length_mm,
        substrate_material,
        mu_joint,
    );
    to_json(&rep)
}

/// Evaluate the 4 open-standard fastener benchmarks (`fixings.rs`).
#[wasm_bindgen(js_name = evaluateFixingBenchmarks)]
pub fn evaluate_fixing_benchmarks_wasm(
    input_json: &str,
    samples_json: &str,
    target_pf: f64,
) -> Result<String, JsValue> {
    use fieldsmith_doc::fixings::{
        evaluate_open_standard_benchmarks_with_samples, FailureSampleRow, FixingEnvelopeInput,
    };
    let inp: FixingEnvelopeInput = serde_json::from_str(input_json)
        .map_err(|e| js_err(format!("invalid FixingEnvelopeInput JSON: {e}")))?;
    let samples: Vec<FailureSampleRow> = if samples_json.trim().is_empty() {
        Vec::new()
    } else {
        serde_json::from_str(samples_json)
            .map_err(|e| js_err(format!("invalid FailureSampleRow[] JSON: {e}")))?
    };
    let active = (!samples.is_empty()).then_some(samples.as_slice());
    let rows = evaluate_open_standard_benchmarks_with_samples(&inp, active, target_pf);
    to_json(&rows)
}

/// Inspect an existing bolt/screw hardware stack by node ID (`fixings.rs`).
#[wasm_bindgen(js_name = inspectFixingStack)]
pub fn inspect_fixing_stack_wasm(
    doc_json: &str,
    selected_node_id: &str,
) -> Result<String, JsValue> {
    use fieldsmith_doc::fixings::inspect_fixing_group_stack;
    let doc = doc_from(doc_json)?;
    let info = inspect_fixing_group_stack(&doc, selected_node_id);
    to_json(&info)
}

/// Return `true` when `doc_json` represents a clinched S-Lock joint (`clinching.rs`).
#[wasm_bindgen(js_name = isClinchingDoc)]
pub fn is_clinching_doc_wasm(doc_json: &str) -> Result<bool, JsValue> {
    use fieldsmith_doc::clinching::is_clinching_document;
    let doc = doc_from(doc_json)?;
    Ok(is_clinching_document(&doc))
}

/// Extract `ClinchingSpec` from `doc_json` (`clinching.rs`).
#[wasm_bindgen(js_name = extractClinchingSpec)]
pub fn extract_clinching_spec_wasm(doc_json: &str) -> Result<String, JsValue> {
    use fieldsmith_doc::clinching::extract_clinching_spec_from_doc;
    let doc = doc_from(doc_json)?;
    let spec = extract_clinching_spec_from_doc(&doc);
    to_json(&spec)
}

/// Evaluate single-point clinching mechanics at `x_override_mm` (`NaN` -> `spec.bottom_thickness_x_mm`).
#[wasm_bindgen(js_name = evaluateClinchingPoint)]
pub fn evaluate_clinching_point_wasm(
    spec_json: &str,
    x_override_mm: f64,
) -> Result<String, JsValue> {
    use fieldsmith_doc::clinching::{evaluate_clinching_at_x, ClinchingSpec};
    let spec: ClinchingSpec = serde_json::from_str(spec_json)
        .map_err(|e| js_err(format!("invalid ClinchingSpec JSON: {e}")))?;
    let x_opt = x_override_mm.is_finite().then_some(x_override_mm);
    let pt = evaluate_clinching_at_x(&spec, x_opt);
    to_json(&pt)
}

/// Analyze the 51-point clinching hat-curve process window and optimal `X*` (`clinching.rs`).
#[wasm_bindgen(js_name = analyzeClinchingWindow)]
pub fn analyze_clinching_window_wasm(spec_json: &str) -> Result<String, JsValue> {
    use fieldsmith_doc::clinching::{analyze_clinching_process_window, ClinchingSpec};
    let spec: ClinchingSpec = serde_json::from_str(spec_json)
        .map_err(|e| js_err(format!("invalid ClinchingSpec JSON: {e}")))?;
    let win = analyze_clinching_process_window(&spec);
    to_json(&win)
}

/// Run standalone 3D P2 transient thermo-elasticity (`BDF2`) on `doc_json` (`transient.rs`).
#[wasm_bindgen(js_name = solveTransientFsm)]
pub fn solve_transient_fsm_wasm(
    doc_json: &str,
    t_end: Option<f64>,
    steps: Option<usize>,
    t_init: Option<f64>,
    dofs: Option<usize>,
    h: Option<f64>,
) -> Result<String, JsValue> {
    let doc = doc_from(doc_json)?;
    let res = match (dofs, h) {
        (Some(n), _) => Resolution::Dofs(n),
        (None, Some(h)) => Resolution::Size(h),
        (None, None) => Resolution::Dofs(35_000),
    };
    let (provenance, cases) =
        fieldsmith_core::transient::analyse_transient(&doc, res, clock, t_end, steps, t_init)
            .map_err(js_err)?;
    #[derive(Serialize)]
    struct Out {
        provenance: Provenance,
        cases: Vec<fieldsmith_core::transient::TransientCaseReport>,
    }
    to_json(&Out { provenance, cases })
}
