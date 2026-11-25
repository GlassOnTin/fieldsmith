// WebAssembly access (main thread and the analysis worker). All documents cross the
// boundary as JSON.
//
// Two builds of the same crate: `pkg-mt` (shared memory, a rayon pool on Web Workers) and
// `pkg` (single thread). Shared memory needs a cross-origin isolated page (COOP/COEP
// headers), so the threaded build loads only when `crossOriginIsolated` holds; only the
// chosen variant is fetched.
import type * as W from '../pkg/fieldsmith_wasm.js';
import type {
  DocCommand,
  DocCommandOutcome,
  Document,
  Face,
  Material,
  ObserveSpec,
  ParametricSketch,
  SketchMacro,
  SketchPresetMeta,
  SketchSolveReport,
  UncertaintySpec,
  Vec3,
} from './types';
import { withLetTables } from './types';

/** The bound API (the two builds differ only in their init entry points). */
let w: Omit<typeof W, 'default' | 'initSync'>;
let ready: Promise<void> | null = null;

/** True once `loadWasm()` has resolved and `w` is ready for synchronous calls. */
export function isWasmLoaded(): boolean {
  return typeof w !== 'undefined';
}

/** Whether this context can run the threaded build. */
export const threaded: boolean = typeof crossOriginIsolated !== 'undefined' && crossOriginIsolated;

/** Load the wasm module. `pool` (worker only): start the rayon pool on that many threads
 * — the threaded build runs rayon work on the calling thread until it does. */
export function loadWasm(opts: { pool?: number } = {}): Promise<void> {
  if (!ready) {
    ready = (async () => {
      if (threaded) {
        const [m, u] = await Promise.all([
          import('../pkg-mt/fieldsmith_wasm.js'),
          import('../pkg-mt/fieldsmith_wasm_bg.wasm?url'),
        ]);
        await m.default({ module_or_path: u.default });
        if (opts.pool && opts.pool > 1) {
          await m.initThreadPool(opts.pool);
        }
        w = m;
      } else {
        const [m, u] = await Promise.all([
          import('../pkg/fieldsmith_wasm.js'),
          import('../pkg/fieldsmith_wasm_bg.wasm?url'),
        ]);
        await m.default({ module_or_path: u.default });
        w = m;
      }
    })();
  }
  return ready;
}

export type ParseResult = { ok: Document } | { error: { line: number; message: string } };

export function parseFsm(text: string): ParseResult {
  const r = JSON.parse(w.parse_fsm(text));
  if ('ok' in r) withLetTables(r.ok);
  return r;
}

export function printFsm(doc: Document): string {
  return w.print_fsm(JSON.stringify(doc));
}

export function validate(doc: Document): string[] {
  return JSON.parse(w.validate(JSON.stringify(doc)));
}

/** Validation plus the material-labelling warnings (the solve caveat: analysis stays
 * single-material). */
export function validateWithWarnings(doc: Document): { errors: string[]; warnings: string[] } {
  return JSON.parse(w.validateWithWarnings(JSON.stringify(doc)));
}

/** A compiled load-density fn for the setup editor (M11): the band domain, 121 samples of
 * q(x) at y = 0, the per-1-mm integral over those samples, and the validate() strings. */
export interface LoadFnProbe {
  ok: boolean;
  error?: string;
  domain?: { lo: number; hi: number; from: 'bands' | 'requested' };
  bands?: { lo: number; hi: number }[];
  xs?: number[];
  q?: number[];
  integral?: number;
  checks?: string[];
}

export function loadFnProbe(src: string, lo: number, hi: number): LoadFnProbe {
  return JSON.parse(w.loadFnProbe(src, lo, hi));
}

export interface SpatialFnProbe {
  ok: boolean;
  error?: string;
  coord?: 'x' | 'y' | 'z' | 'r';
  domain?: { lo: number; hi: number; from: 'domain' | 'requested' };
  bands?: { lo: number; hi: number }[];
  xs?: number[];
  ys?: number[];
  min?: number | null;
  max?: number | null;
  checks?: string[];
}

export function spatialFnProbe(
  src: string,
  doc: Document,
  lo = 0,
  hi = 50,
  nonNegative = false,
): SpatialFnProbe {
  return JSON.parse(w.spatialFnProbe(src, JSON.stringify(doc), lo, hi, nonNegative));
}

export function materialLibrary(): Material[] {
  return JSON.parse(w.material_library());
}

export interface ShaderInfo {
  source: string;
  bounds: [Vec3, Vec3] | null;
  /** `vec2 fs_ident(vec3 p)` → (leaf index, face code). */
  ident: string;
  /** Leaf ids in `fs_ident` index order. */
  leaves: string[];
  /** Mesh texture specs to bind as `u_mesh{slot}` / `u_mesh{slot}p`. */
  meshes: MeshTexInfo[];
  /** Filled documents: the program carries `vec4 fs_core(vec3 p)`, the interior pass. */
  core: boolean;
  /** The core pass's `u_param` grid spec — bind its data (via `previewFillParamData`) as
   * the texture; `null` means a single-node grid whose literal the source already embeds.
   * `core` with `grid: null` is fine; both `false` together for body-only programs. */
  grid: { dims: [number, number, number]; origin: Vec3; spacing: number } | null;
}

/** One emitted mesh texture slot (matches `MeshTexOut` in Rust). */
export interface MeshTexInfo {
  slot: number;
  /** Registry key as 16 hex digits (u64 values exceed JS number precision); the serde
   * name `key_hex` crosses verbatim, as with `ImportReport.open_edges`. */
  key_hex: string;
  dims: [number, number, number];
  origin: Vec3;
  spacing: number;
  patch: boolean;
}

/** Face encoding used by generated GLSL (matches `Face::ALL` in Rust). */
export const FACE_CODES: Face[] = ['all', 'px', 'nx', 'py', 'ny', 'pz', 'nz', 'side', 'top', 'bottom'];

export function bodyShader(doc: Document): ShaderInfo {
  return JSON.parse(w.body_shader(JSON.stringify(doc)));
}

/** Data for the `u_param` texture named by `bodyShader`'s `grid` (f32, row-major with x
 * fastest). Re-derived per call; always in sync with the grid spec the same document's
 * `bodyShader` reported. */
export function previewFillParamData(doc: Document): Float32Array {
  return w.previewFillParamData(JSON.stringify(doc));
}

/** One shape as placed in the model, for drawing a ghost. */
export function shapeShader(doc: Document, id: string): ShaderInfo {
  return JSON.parse(w.shape_shader(JSON.stringify(doc), id));
}

export interface OverlayItem {
  selectors: { shape: string; face: Face }[];
  color: [number, number, number];
}

export function overlayShader(doc: Document, items: OverlayItem[]): string {
  return w.overlay_shader(JSON.stringify(doc), JSON.stringify(items));
}

export function evalBody(doc: Document, points: Float64Array): Float64Array {
  return w.eval_body(JSON.stringify(doc), points);
}

/** The interior (core) field of the preview fill, at the same points — the Rust twin of the
 * shader's `fs_core`. */
export function evalCore(doc: Document, points: Float64Array): Float64Array {
  return w.eval_core(JSON.stringify(doc), points);
}

/** [`evalCore`] with the `u_param` grid data supplied explicitly, so both sides of the V16
 * comparison consume the exact texel values the GPU texture holds (some stacks quantize
 * float-texture uploads to half precision). */
export function evalCoreWithParam(doc: Document, param: Float32Array, points: Float64Array): Float64Array {
  return w.eval_core_with_param(JSON.stringify(doc), param, points);
}

export interface PickHit {
  t: number;
  point: Vec3;
  normal: Vec3;
  shape: string | null;
  face: Face | null;
  /** Surface patch of the hit on a mesh leaf (`mesh1.p3` selectors); null for prim faces. */
  patch: number | null;
}

export function pick(doc: Document, o: Vec3, d: Vec3): PickHit | null {
  return JSON.parse(w.pick(JSON.stringify(doc), o[0], o[1], o[2], d[0], d[1], d[2]));
}

export function nodeFaces(doc: Document, id: string): Face[] {
  return JSON.parse(w.node_faces(JSON.stringify(doc), id));
}

export function bodyBounds(doc: Document): [Vec3, Vec3] | null {
  return JSON.parse(w.body_bounds(JSON.stringify(doc)));
}

// ---- mesh import ---------------------------------------------------------------------

/** One imported part's report (mirrored into its node; shown again after reload). */
export interface ImportReport {
  name: string;
  /** Generated node id (unique against the document's ids). */
  id: string;
  tris: number;
  /** Welded vertex count — what the voxeliser consumed. */
  verts: number;
  patches: number;
  open_edges: number;
  /** Baked world-space bounds (mm): [xmin, ymin, zmin, xmax, ymax, zmax]. */
  bbox: [number, number, number, number, number, number];
  /** 16 hex digits — the mesh node's `hash` field. */
  hash: string;
  /** Requested voxel spacing (mm); the baked grid spacing is `spacing`. */
  voxel: number;
  spacing: number;
  cells: number;
  ms: number;
}

/** Import result: nodes to splice into `doc.root` plus per-part reports. */
export interface ImportOut {
  nodes: Document['root'];
  parts: ImportReport[];
  ms: number;
}

/** Import GLB / STL / OBJ / 3MF bytes (`kind`: 'glb' | 'stl' | 'obj' | '3mf') into mesh
 * nodes. Units and up-axis default per kind (GLB: m + Y-up; STL/OBJ: mm + Z-up; 3MF:
 * the file's own `<model unit>` already scaled to mm) and are baked into the grid. */
export function importMesh(
  bytes: Uint8Array,
  kind: 'glb' | 'stl' | 'obj' | '3mf',
  opts: { units?: string; up?: string; voxel?: number; src?: string; ids?: string[] } = {},
): ImportOut {
  return JSON.parse(w.importMesh(bytes, kind, JSON.stringify({
    units: opts.units ?? null,
    up: opts.up ?? null,
    voxel: opts.voxel ?? null,
    src: opts.src ?? '',
    ids: opts.ids ?? [],
  })));
}

/** One hydrated mesh grid, read back by key for Data3DTexture upload (wasm-bindgen handle:
 * getters are methods; typed arrays are copies, not wasm-memory views). */
export interface GridInfo {
  keyHex(): string;
  origin(): Float64Array;
  spacing(): number;
  dims(): Uint32Array;
  patch(): boolean;
  /** Signed distances (f32, row-major x fastest). */
  dist(): Float32Array;
  /** Patch ids (u16, same layout; 65535 = unclaimed), undefined when unpatched. */
  patchData(): Uint16Array | undefined;
}

/** Read a hydrated mesh grid by its 16-hex key. Throws when unhydrated (open the .fsmz or
 * re-import first). */
export function meshGrid(keyHex: string): GridInfo {
  return w.meshGrid(keyHex);
}

/** Grid spec for `hydrateGrid` (matches `HydrateMesh` in Rust). */
export interface HydrateSpec {
  /** 16 hex digits. */
  key: string;
  origin: Vec3;
  spacing: number;
  dims: [number, number, number];
  bbox: [number, number, number, number, number, number];
  tris: number;
  patches: number;
  open_edges: number;
}

/** Register a mesh grid in this context's registry (the worker and the main thread each
 * keep their own). Returns the 16-hex key. Throws on a malformed key, a length/f64-count
 * mismatch against `dims` or a non-finite distance. */
export function hydrateGrid(spec: HydrateSpec, dist: Float32Array, patch?: Uint16Array): string {
  return w.hydrateMesh(JSON.stringify(spec), dist, patch);
}

/** Whether the grid behind `keyHex` is in this context's registry. */
export function meshHydrated(keyHex: string): boolean {
  return w.meshHydrated(keyHex);
}

// ---- .fsmz sidecar --------------------------------------------------------------------

/** One mesh-grid record in a sidecar manifest (matches `ManifestMesh` in Rust). */
export interface ManifestMesh {
  hash: string;
  units: string;
  up: string;
  voxel: number;
  origin: Vec3;
  spacing: number;
  dims: [number, number, number];
  tris: number;
  patches: number;
  open_edges: number;
  dist_crc32: number;
  patch: boolean;
  patch_crc32?: number;
}

/** One region-driven extend record (matches `ManifestExtend` in Rust): the derived sweep
 * grid keyed by its recipe (parent mesh, patch ids, direction, length). */
export interface ManifestExtend {
  /** The extend node's id. */
  id: string;
  /** 16 hex digits — the derived grid's key; the data entry is `ext-<hash>.dist`. */
  hash: string;
  region: string;
  /** Hash of the parent mesh node the sweep is derived from. */
  parent_hash: string;
  /** The region's patch ids naming the parent, sorted and deduped. */
  patch_ids: number[];
  dir: Vec3;
  len: number;
  origin: Vec3;
  spacing: number;
  dims: [number, number, number];
  bbox: [number, number, number, number, number, number];
  dist_crc32: number;
}

export interface SidecarManifest {
  v: number;
  meshes: ManifestMesh[];
  /** Extends records: absent from writers predating them. */
  extends?: ManifestExtend[];
}

/** Load a `.fsmz` sidecar: `{doc, manifest}`; the mesh-grid registry is hydrated as a
 * side effect. Throws naming the reason — an unreadable archive or a doc/manifest
 * disagreement — with the failing entry or hash named. */
export function loadFsmz(bytes: Uint8Array): { doc: Document; manifest: SidecarManifest } {
  const r = JSON.parse(w.loadFsmz(bytes));
  withLetTables(r.doc);
  return r;
}

/** Write the `.fsmz` sidecar for the document. Throws naming the hash when a mesh grid is
 * not hydrated (re-import the source or load the sidecar first). */
export function saveFsmz(doc: Document): Uint8Array {
  return w.saveFsmz(JSON.stringify(doc));
}

// ---- analysis ----------------------------------------------------------------------

export interface Quality {
  tets: number;
  min_dihedral_deg: number;
  max_dihedral_deg: number;
  min_volume_ratio: number;
}

export interface SolveReport {
  dofs: number;
  free_dofs: number;
  coarse_dofs: number;
  iterations: number;
  rel_residual: number;
  converged: boolean;
}

export interface Provenance {
  elements: number;
  order: number;
  nodes: number;
  dofs: number;
  element_size: number;
  mesh_ms: number;
  solve_ms: number;
  /** Thermal cases' conduction + expansion solve time; 0 for documents without
   * temperature statements. Included in total_ms. */
  thermal_ms?: number;
  total_ms: number;
  quality: Quality;
  iterations: number;
}

export interface ContactReport {
  id: string;
  region: string;
  max_contact_pressure_mpa: number;
  contact_force_n: number;
  total_area_mm2: number;
  active_area_mm2: number;
  contact_area_ratio: number;
  max_penetration_mm: number;
  max_liftoff_mm: number;
  active_set_iters: number;
}

export interface MaterialCaseSummary {
  material_id: string;
  material_name: string;
  is_primary: boolean;
  elements: number;
  volume_mm3: number;
  mass_g: number;
  e_mpa: number;
  nu: number;
  yield_mpa: number;
  max_vm_elem: number;
  safety_factor: number;
  max_displacement: number;
  max_uz: number;
}

export interface HertzContactReport {
  id: string;
  mode: string;
  target_material_id: string;
  target_material_name: string;
  indenter_material_id: string;
  r_mm: number;
  contact_length_mm?: number | null;
  force_n: number;
  wedge: number;
  e_star_mpa: number;
  half_width_or_radius_mm: number;
  p0_mpa: number;
  p0_wedge_mpa: number;
  target_yield_mpa: number;
  yield_sf: number;
  brinell_sf: number;
  brinells: boolean;
}

export interface CaseSummary {
  name: string;
  max_von_mises: number;
  max_vm_elem: number;
  max_displacement: number;
  /** The raw-force compliance fᵀu the solve saw, in N·mm — fieldsmith-solve's
   * certified lower-bound readout (`bounds` module). */
  compliance: number;
  /** The recovered-stress upper bound when equilibrium analysis was asked; absent otherwise. */
  compliance_upper?: number | null;
  solve: SolveReport;
  /** Applied-load provenance when the case has resolved loads (serde field of
   * fieldsmith_core::CaseResult; absent on older bundles). */
  load_reports?: LoadReport[];
  /** Certified per-patch 3D unilateral Signorini–Winkler contact reports when active. */
  contact_reports?: ContactReport[];
  /** Per-material continuum breakdown on multi-material assemblies. */
  material_summaries?: MaterialCaseSummary[];
  /** Analytical Hertzian bearing/socket-rim contact & brinelling checks (`hertz` statements). */
  hertz_reports?: HertzContactReport[];
  /** Thermal case only (M14): the nodal °C field, and the conduction solve's own
   * report (`solve` is the expansion solve's report). */
  temperature?: number[];
  conduction?: SolveReport;
}

/** What one labelled load applied at the solve (M11 provenance): resultant and moment
 * about the document origin, and for distributed (`fn=`) loads the unscaled density
 * resultant, the factor `total=` applied and the face-frame fit numbers. */
export interface LoadReport {
  id: string;
  region: string;
  facets: number;
  resultant: Vec3;
  moment: Vec3;
  unscaled: number;
  scale: number;
  fit_rms: number | null;
  fit_extent: number | null;
}

/** The natural frequencies `solve modes=<n>` adds to an analysis (M8): Hz, ascending. The
 * eigenvalues are ω² (rad/s)² in the same order. */
export interface ModalInfo {
  frequencies: number[];
  eigenvalues: number[];
  solve_ms: number;
}

/** One time-step frame summary in a 3D P2 BDF2 transient thermo-elastic run. */
export interface TransientStepSummary {
  step: number;
  time_s: number;
  min_temp_c: number;
  max_temp_c: number;
  mean_temp_c: number;
  max_vm_elem: number;
  max_von_mises: number;
  max_displacement: number;
  conduction_iterations: number;
  elastic_iterations: number;
}

/** Full per-case transient thermo-elastic timeline & thermal-shock report. */
export interface TransientCaseReport {
  case_name: string;
  scheme: string;
  t_init_c: number;
  t_ref_c: number;
  t_end_s: number;
  dt_s: number;
  steps_count: number;
  diffusivity_mm2_s: number;
  peak_vm_elem: number;
  peak_von_mises: number;
  peak_displacement: number;
  t_at_peak_vm_s: number;
  step_at_peak_vm: number;
  min_temp_overall_c: number;
  max_temp_overall_c: number;
  final_min_temp_c: number;
  final_max_temp_c: number;
  final_vm_elem: number;
  steady_limit_vm_elem?: number | null;
  shock_amplification?: number | null;
  timeline: TransientStepSummary[];
}

/** Transferred typed-array frames for one transient thermal case across `0..=steps`. */
export interface TransientFramePack {
  caseName: string;
  temperature: Float64Array[];
  vmElem: Float64Array[];
  u: Float64Array[];
}

export interface AnalysisMeta {
  provenance: Provenance;
  cases: CaseSummary[];
  /** Per-case 3D P2 BDF2 transient thermo-elastic timelines when `solve t_end=<s>` is active. */
  transient?: TransientCaseReport[];
  /** Per-case peak inter-layer peel utilization (≥ 0; ≥ 1.0 exceeds layer bond). */
  max_layer_peel?: number[];
  /** Solid part mass in grams (from field volume × material density). */
  mass_g?: number;
  yield_strength: number;
  yield_z?: number;
  shear_z?: number;
  build_angles?: [number, number];
  best_build_angles?: [number, number];
  min_peak_peel?: number;
  worst_build_angles?: [number, number];
  max_peak_peel?: number;
  poisson: number;
  /** Fill levels only: the fill's thermal cases re-solved through the core — conduction on
   * the fill's per-element conductivity map, expansion on the graded moduli — in
   * `doc.thermalCases()` order (serde name). Empty without temperature/convection/flux
   * statements. `cases` stays the mechanical re-solves on the raw wasm meta; the worker
   * appends these to the packed level's `cases` (mechanical first, thermal after — the
   * solid path's own order) so the Results lens sees one list. */
  thermal_cases?: CaseSummary[];
  /** Fill levels only: solid-reference per-case maxima in `cases` order (serde name). */
  solid_cases?: CaseMax[];
  /** Fill levels only: the graded re-solve's per-case strength-utilization factor — the
   * max element von Mises over the fraction-scaled yield (the fill.rs strength law).
   * Length and order = `cases` BEFORE the worker appends thermal slots (those carry
   * `null`). `null` entries where the document material states no yield. */
  yield_utilization?: (number | null)[];
  /** Fill levels only: the graded re-solve's per-case buckling-utilization factor — the
   * max lattice-element compressive magnitude over the buckling law's stress (the
   * fill.rs buckling law; the solid skin's check is the yield factor's). Length and
   * order = `cases` BEFORE the worker appends thermal slots (those carry `null`). */
  buckling_utilization?: (number | null)[];
  /** Fill levels only: the fill spec, masses and the achieved density window. */
  fill?: FillInfo;
  /** When the document's `solve modes` asks for it: the first modes of the static mesh. */
  modes?: ModalInfo;
  /** When `doc.system_block` is present: solved 0D/1D station profiles, extracted 3D `section` summaries, and converged objectives. */
  system?: DeclarativeSystemVisual;
  /** When `doc.machine_block` is present: solved CNC Machine Twin compliance, compensation, and engagement diagnostics. */
  machine?: MachineTwinResult;
  /** When `doc.channel` is present: solved 1D SDF / porous-TPMS <-> 3D P2 thermo-elastic fixed-point closure. */
  channel?: CoupledChannelResult;
}

/** The wasm `AnalysisOut` handle. Typed arrays are views into wasm memory — copy before
 * transferring (`arr.slice()`). */
export interface AnalysisHandle {
  metaJson(): string;
  nodes(): Float64Array;
  tets?(): Uint32Array;
  surfaceFacets(): Uint32Array;
  surfaceOwner(): Uint32Array;
  surfaceRegion(): Uint32Array;
  /** Concatenated per-region facet sets, blocks in doc.regions order; block `ri` spans
   * `regionFacetOffsets[ri] .. [ri + 1]`. Unlike `surfaceRegion` a facet claimed by several
   * regions appears in every claiming region's block. */
  regionFacetSets(): Uint32Array;
  /** Cumulative sizes of the `regionFacetSets` blocks, length = number of regions + 1. */
  regionFacetOffsets(): Uint32Array;
  /** case index must be < `meta.cases.length` */
  u(ci: number): Float64Array;
  vmNodal(ci: number): Float64Array;
  /** Case index must be < `meta.cases.length`. */
  vmElem(ci: number): Float64Array;
  /** Element-centroid symmetric Cauchy stress tensor per case (6 * n_tets floats: xx, yy, zz, xy, yz, xz). */
  stressElem?(ci: number): Float64Array;
  /** Element-centroid equivalent plastic strain per case (n_tets floats, %). */
  plasticStrainElem?(ci: number): Float64Array;
  /** Nodal 3D temperature gradient [dT/dx, dT/dy, dT/dz] (°C/mm, 3 * n_nodes floats) on thermal cases. */
  gradTNodal?(ci: number): Float64Array;
  vmEnvelope(): Float64Array;
  vmElemEnvelope(): Float64Array;
  /** Element-centroid inter-layer peel utilization per case (×). */
  peelElem(ci: number): Float64Array;
  /** Envelope inter-layer peel utilization per element across cases (×). */
  peelElemEnvelope(): Float64Array;
  /** Nodal temperature of one case (°C); empty when the case is mechanical. */
  temperature(ci: number): Float64Array;
  /** Nodal unilateral contact pressure of one case (MPa, ≥ 0; empty when no contact is active). */
  contactPressure?(ci: number): Float64Array;
  /** Mass-normalised mode shapes the run solved (solid handle only): how many. 0 without
   * a `solve modes=` on the document; the graded handle carries none. */
  modeShapeCount?(): number;
  /** One mode shape's nodal displacements, 3 per node — empty when absent or the index is
   * out of range. */
  modeShape?(index: number): Float64Array;
  /** Number of transient thermal cases solved when `solve t_end=<s>` is active. */
  transientCaseCount?(): number;
  /** Number of frames (`steps + 1`, covering `t = 0 .. t_end`) in transient case `ti`. */
  transientStepCount?(ti: number): number;
  /** Nodal temperature (°C) at frame `step` of transient case `ti`. */
  transientTemperature?(ti: number, step: number): Float64Array;
  /** Element-centroid von Mises thermal-shock stress (MPa) at frame `step` of transient case `ti`. */
  transientVmElem?(ti: number, step: number): Float64Array;
  /** Nodal von Mises stress (MPa) at frame `step` of transient case `ti`. */
  transientVmNodal?(ti: number, step: number): Float64Array;
  /** Nodal thermal displacement (3 per node, mm) at frame `step` of transient case `ti`. */
  transientU?(ti: number, step: number): Float64Array;
  free(): void;
}

export function analyse(
  doc: Document,
  opts: { h?: number; dofs?: number; equilibrate?: boolean } = {},
): AnalysisHandle {
  return w.analyse(JSON.stringify(doc), opts.h, opts.dofs, opts.equilibrate);
}

// ---- graded fill analysis -------------------------------------------------------------

export interface CaseMax {
  name: string;
  max_vm_elem: number;
  max_displacement: number;
}

export interface TpmsHxReport {
  inlet: string;
  outlet: string;
  fluid: string;
  cold_fluid: string;
  arrangement: string;
  inlet_area_mm2: number;
  outlet_area_mm2: number;
  core_volume_mm3: number;
  mean_porosity: number;
  effective_permeability_mm2: number;
  forchheimer_beta_per_m: number;
  mean_area_density_per_m: number;
  wetted_area_cm2: number;
  mean_hydraulic_diam_mm: number;
  inlet_pressure_kpa: number;
  outlet_pressure_kpa: number;
  pressure_drop_kpa: number;
  cold_pressure_drop_kpa: number;
  darcy_share_pct: number;
  hot_pumping_power_w: number;
  pumping_power_w: number;
  mean_superficial_vel_m_s: number;
  max_superficial_vel_m_s: number;
  mean_reynolds: number;
  picard_iters: number;
  mean_h_hot_w_m2_k: number;
  mean_h_cold_w_m2_k: number;
  wall_k_w_m_k: number;
  ua_w_k: number;
  ntu: number;
  capacity_ratio_cr: number;
  effectiveness: number;
  heat_duty_w: number;
  power_density_kw_per_l: number;
  hot_inlet_temp_c: number;
  hot_outlet_temp_c: number;
  cold_inlet_temp_c: number;
  cold_outlet_temp_c: number;
}

export interface FillInfo {
  family: string;
  mode: string;
  cell: number;
  skin: number;
  skin_max?: number | null;
  rho_min: number;
  rho_max: number;
  curve: number;
  min_wall: number;
  /** Achieved design density after wall clamps (min, max) — what the lattice actually is. */
  rho_design: [number, number];
  sigma_ref: number;
  strength_coef?: number;
  strength_exp?: number;
  buckling_coef?: number;
  buckling_exp?: number;
  lattice_adjoint_sensitivity_sum?: number[];
  /** Solved 3D P2 Darcy–Forchheimer hydraulic & two-stream ε–NTU summary when `doc.hx` is set. */
  hx?: TpmsHxReport | null;
  mass_g: number;
  solid_mass_g: number;
  fill_ms: number;
  solve_ms: number;
}

/** The wasm `GradedOut` handle: solid mesh plus the graded re-solve. The solid reference
 * maxima are in `metaJson().solidCases`; all displacement/stress getters are the graded
 * solve. Typed arrays are views into wasm memory — copy before transferring (`arr.slice()`). */
export interface GradedHandle extends AnalysisHandle {
  /** Nodal temperature of one graded thermal case (°C) — the conduction field solved
   * through the fill's per-element conductivity map. Empty for a mechanical index or a
   * document without thermal statements; case indices span `meta.thermal_cases`. */
  thermalTemperature(ci: number): Float64Array;
  /** Nodal displacement of one graded thermal case, 3 per node (mm). The Results lens
   * reads these through the worker's packed level (thermal cases are appended to the
   * level's `cases`); the direct getter is for the e2e fixtures. */
  thermalU(ci: number): Float64Array;
  /** Element-centroid von Mises of one graded thermal case (MPa), the readout statistic
   * per V3.md. Packed into the level's `cases` by the worker; direct getter for e2e. */
  thermalVmElem(ci: number): Float64Array;
  /** Element-centroid inter-layer peel utilization of one graded thermal case (×). */
  thermalPeelElem(ci: number): Float64Array;
  thermalStressElem?(ci: number): Float64Array;
  thermalGradTNodal?(ci: number): Float64Array;
  thermalContactPressure?(ci: number): Float64Array;
  /** Most-compressive principal stress of one graded mechanical case at the element
   * centroids (MPa, ≤ 0) — the buckling indicator's load measure; direct getter for e2e. */
  sigmaMinElem(ci: number): Float64Array;
  /** Per-element class: 0 solid (skin, protected), 1 lattice, 2 void. */
  class(): Uint8Array;
  /** Per-element material fraction of the fill (1 solid, 0 void; the modulus input). */
  rhoElem(): Float64Array;
  /** Exact 3D P2 self-adjoint compliance sensitivity ∂C/∂ρ_e (N·mm) per element. */
  dcDrhoElem?(): Float64Array;
  /** Nodal 3D P2 Darcy–Forchheimer porous pressure field (kPa; empty when `doc.hx` is absent). */
  porousPressure?(): Float64Array;
  /** Graded density parameter grid `[ox, oy, oz, spacing]` (mm). */
  fillParamSpec(): Float64Array;
  /** Graded density parameter grid dims `[nx, ny, nz]`. */
  fillParamDims(): Uint32Array;
  /** Graded density parameter grid values, row-major with x fastest. */
  fillParamData(): Float32Array;
}

export function analyseGraded(doc: Document, opts: { h?: number; dofs?: number } = {}): GradedHandle {
  return w.analyseGraded(JSON.stringify(doc), opts.h, opts.dofs);
}

// ---- export (make lens) -------------------------------------------------------------

/** What the export mesh is, measured against the field it came from. */
export interface ExportMeta {
  /** "solid" or "graded fill". */
  what: string;
  /** Mesh spacing (mm). */
  h: number;
  verts: number;
  tris: number;
  field_volume: number;
  field_err: number;
  mesh_volume: number;
  delta_pct: number;
  open_edges: number;
  non_manifold_edges: number;
  orientation_defects: number;
  degenerate_triangles: number;
  self_intersections: number;
  total_area_mm2?: number;
  overhang_area_mm2?: number;
  overhang_fraction?: number;
  max_overhang_deg?: number;
  build_ms: number;
  mesh_ms: number;
  ref_ms: number;
  scan_ms: number;
}

/** The wasm `MeshOut` handle: the exported triangles plus queries over them. Typed arrays
 * are views into wasm memory — copy before transferring (`arr.slice()`). */
export interface MeshHandle {
  metaJson(): string;
  verts(): Float64Array;
  tris(): Uint32Array;
  stlBytes(): Uint8Array;
  threeMfBytes(): Uint8Array;
  sliceAt(z: number): Float64Array;
  free(): void;
}

/** A graded handle also exports its stored fill without re-solving. */
export type GradedHandleWithExport = GradedHandle & {
  export(h: number): MeshHandle;
  sliceFieldAt(z: number, h: number): Float64Array;
  exportSliceStack3mf(layerH: number, h: number): Uint8Array;
};

export function exportSolid(doc: Document, h: number): MeshHandle {
  return w.exportSolid(JSON.stringify(doc), h);
}

/** Export the graded fill, building it (stress solve included) when no handle is at hand. */
export function exportGraded(doc: Document, h: number): MeshHandle {
  return w.exportGraded(JSON.stringify(doc), h);
}

/** Slice the implicit field directly at height `z` (mm) with X/Y spacing `h` (mm). */
export function sliceFieldAt(doc: Document, z: number, h: number, solid: boolean): Float64Array {
  return w.sliceFieldAt(JSON.stringify(doc), z, h, solid);
}

/** Export a 2D slice stack (`<s:slicestack>` in 3MF Slice Extension) directly from the field. */
export function exportSliceStack3mf(doc: Document, layerH: number, h: number, solid: boolean): Uint8Array {
  return w.exportSliceStack3mf(JSON.stringify(doc), layerH, h, solid);
}

/** The graded parameter grid riding a fill level: spec `[ox, oy, oz, spacing]`, dims
 * `[nx, ny, nz]`, values row-major with x fastest (mm). */
export interface FillParamLevel {
  spec: Float64Array;
  dims: Uint32Array;
  data: Float32Array;
}

/** One ladder level streamed back from the analysis worker. Typed arrays are standalone
 * copies (transferred buffers). */
export interface LevelResult {
  label: string;
  meta: AnalysisMeta;
  nodes: Float64Array;
  /** 4 corner node indices per tetrahedron (4 * n_tets). */
  tets?: Uint32Array;
  surfaceFacets: Uint32Array;
  surfaceOwner: Uint32Array;
  /** Region index per surface facet (u32::MAX = none); indexes doc.regions. */
  surfaceRegion: Uint32Array;
  /** Concatenated per-region facet sets (blocks in doc.regions order) plus their cumulative
   * offsets, length regions+1. Overlapping regions each keep the facets they claim. */
  regionFacetSets: Uint32Array;
  regionFacetOffsets: Uint32Array;
  /** Nodal displacements per case, 3 per node (mm). */
  u: Float64Array[];
  /** Element-centroid von Mises per case (MPa). */
  vmElem: Float64Array[];
  /** Element-centroid symmetric Cauchy stress tensor per case (6 * n_tets: xx, yy, zz, xy, yz, xz). */
  stressElem?: Float64Array[];
  /** Element-centroid equivalent plastic strain per case (n_tets, %). */
  plasticStrainElem?: Float64Array[];
  /** Element-centroid inter-layer peel utilization per case (×). */
  peelElem: Float64Array[];
  /** Nodal °C per case; null for mechanical cases (M14). */
  temperature: (Float64Array | null)[];
  /** Nodal unilateral contact pressure (MPa, ≥ 0) per case; null when no contact is active. */
  contactPressure?: (Float64Array | null)[];
  /** Nodal 3D temperature gradient [dT/dx, dT/dy, dT/dz] (°C/mm, 3 * n_nodes) per case; null for mechanical cases. */
  gradTNodal?: (Float64Array | null)[];
  /** Max over cases of element-centroid von Mises (MPa). */
  vmElemEnvelope: Float64Array;
  /** Max over cases of element-centroid inter-layer peel utilization (×). */
  peelElemEnvelope: Float64Array;
  /** Modal runs only: the mass-normalised mode shapes concatenated, one 3-per-node block
   * per mode (block k spans k·3·nodes .. (k+1)·3·nodes, mesh-node order); null otherwise. */
  modeShapes: Float64Array | null;
  /** Transient thermo-elastic runs (`solve t_end=<s>`): full frame arrays (`0..=steps`) per transient thermal case. */
  transientFrames?: TransientFramePack[];
  /** Fill levels only: per-element class of the same mesh (0 solid / 1 lattice / 2 void). */
  class: Uint8Array | null;
  /** Fill levels with `hx` only: nodal 3D P2 Darcy–Forchheimer porous pressure (kPa). */
  porousPressure?: Float64Array | null;
  /** Fill levels only: the graded parameter grid for the bound texture. */
  fillParam: FillParamLevel | null;
  /** Host-measured wall time of this level in the worker (mesh + solve + the copies to
   * the main thread), ms — the browser-side counterpart of the CLI's one Instant per rung. */
  runMs: number;
}

/** One mesh grid handed to (or from) a worker: spec plus payloads. The typed arrays are
 * plain standalone copies; transfer their buffers for the trip and cache both sides. */
export interface HydrateEntry {
  /** 16 hex digits. */
  key: string;
  origin: Vec3;
  spacing: number;
  dims: [number, number, number];
  bbox: [number, number, number, number, number, number];
  tris: number;
  patches: number;
  open_edges: number;
  dist: Float32Array;
  patch: Uint16Array | null;
}

export type WorkerIn =
  | { type: 'run'; doc: Document }
  | { type: 'export'; doc: Document; h: number; solid: boolean }
  /** Scrub request for the layer preview (slices the export mesh when built, else the field). */
  | { type: 'slice'; z: number; doc?: Document; h?: number; solid?: boolean }
  /** Fetch the export's file bytes (or direct slice-stack 3MF bytes); name echoes back. */
  | { type: 'bytes'; what: 'stl' | '3mf' | 'slices-3mf'; name: string; doc?: Document; layerH?: number; h?: number; solid?: boolean }
  /** Voxelise an imported model in the worker (rayon threads); the grids come back in
   * `importDone` for the main-thread cache. */
  | { type: 'import'; bytes: ArrayBuffer; kind: 'glb' | 'stl' | 'obj' | '3mf'; src: string; opts: { units?: string; up?: string; voxel?: number; ids?: string[] } }
  /** Register mesh grids in the worker's registry (fresh copies — the main-thread cache
   * keeps ownership of its own). Posted before `run`/`export` when the doc carries meshes. */
  | { type: 'hydrate'; entries: HydrateEntry[] }
  /** The parameter sweep (GOAL v0.4 section D & v0.7 M25): 1D or 2D grid of values runs
   * the coarse/refined ladder on a copy of the document, records stream back per point. */
  | { type: 'sweep'; doc: Document; addr: string; values: number[]; addr2?: string; values2?: number[]; rungs: number[] };

export type ExportDone = { meta: ExportMeta };

/** One sweep rung's measured record — the fields the ladder table and the CSV read
 * from the native `RungRecord`. `element_size_mm` rides the same native record but is
 * neither a CSV column nor a UI cell, so the mirror omits it. */
export interface SweepTracked {
  deflection_mm: number;
  vm_mpa: number;
  compliance_nmm: number;
}
export interface SweepChange {
  deflection_rel: number;
  vm_rel: number;
  compliance_rel: number;
}
export interface SweepRecord {
  rung: number;
  target_dofs: number;
  dofs: number;
  elements: number;
  wall_ms: number;
  /** The rung-over-rung change estimate; null on rung 0 (no baseline). */
  change: SweepChange | null;
  tracked: SweepTracked;
}

/** The web sweep's rung schedule — the ladder's own coarse/refined constants, shared
 * with the analysis worker. */
export const COARSE_DOFS = 30_000;
export const FINE_DOFS = 150_000;

export type WorkerOut =
  | { type: 'level'; label: string }
  | { type: 'levelDone'; result: LevelResult }
  | { type: 'done'; skippedFine: string | null }
  /** Import finished: nodes/reports to splice into the document, grids to put in the
   * main-thread cache (their buffers arrive transferred). The worker keeps its own copies
   * hydrated for the next run. */
  | { type: 'importDone'; result: ImportOut; grids: HydrateEntry[] }
  | { type: 'importError'; message: string }
  /** kind 'setup': the study is not analysable yet (no support or no load) — not a failure. */
  | { type: 'error'; message: string; kind?: 'setup' }
  | { type: 'exportStart'; h: number; solid: boolean }
  /** The mesh stays in the worker; `meta` is its health report, `slice`/`bytes` query it. */
  | { type: 'exportDone'; mesh: ExportDone }
  /** `trapped`: the wasm instance hit a trap (e.g. out of memory) and is unusable. */
  | { type: 'exportError'; message: string; trapped?: boolean }
  /** Latest-wins: `z` is the slice this answer belongs to (ignore stale ones), `segs` is
   * packed `[x0, y0, x1, y1, …]` (mm) or null when there is no export mesh. */
  | { type: 'sliceDone'; z: number; segs: Float64Array | null }
  | { type: 'bytesDone'; what: 'stl' | '3mf'; name: string; bytes: ArrayBuffer }
  /** The sweep, streaming: one post per point with that point's full record list
   * (`value` echoes the request order), then a `sweepDone` tally. */
  | {
      type: 'sweepPoint';
      value: number;
      value2?: number;
      values?: Record<string, number>;
      mass_g?: number;
      layer_peel?: number;
      yield_strength?: number;
      f1_hz?: number | null;
      records: SweepRecord[];
    }
  | { type: 'sweepDone'; count: number }
  | { type: 'sweepError'; message: string };

// ---- Coupled Engineering Systems (V52) ---------------------------------------------

export interface CoupledFieldDescriptor {
  name: string;
  symbol: string;
  unit: string;
  reference_scale: number;
  domain: string;
}

export interface CoupledDesignParameter {
  name: string;
  symbol: string;
  unit: string;
  category: string;
  nominal: number;
  min_bound: number;
  max_bound: number;
  fd_step: number;
  cost_rate_per_unit: number;
  description: string;
}

export interface CoupledEpistemicParameter {
  name: string;
  symbol: string;
  unit: string;
  nominal: number;
  std_dev_sigma: number;
  min_bound: number;
  max_bound: number;
  fd_step: number;
  physical_mechanism: string;
}

export type CoupledObjectiveKind =
  | 'Minimize'
  | 'Maximize'
  | { UpperLimit: number }
  | { LowerLimit: number }
  | { TargetBand: { min: number; max: number } };

export interface CoupledObjectiveDescriptor {
  name: string;
  symbol: string;
  unit: string;
  kind: CoupledObjectiveKind;
  description: string;
}

export interface CoupledConservationAudit {
  name: string;
  inflow: number;
  outflow: number;
  source_or_sink: number;
  net_imbalance: number;
  unit: string;
  relative_error: number;
  tolerance: number;
}

export interface CoupledAttributionPoint {
  coord_m: number;
  zone_label: string;
  geometry_profile_m: number;
  primary_temperature_c: number;
  forward_transport_kw: number;
  return_or_loss_transport_kw: number;
  local_defect_birth: number;
  downstream_survival_factor: number;
  surviving_exit_defect: number;
}

export interface CoupledAttributionTrack {
  track_name: string;
  coord_unit: string;
  geometry_label: string;
  defect_label: string;
  defect_unit: string;
  points: CoupledAttributionPoint[];
}

export interface CoupledObjectiveUncertainty {
  objective_index: number;
  name: string;
  unit: string;
  nominal_p50: number;
  std_dev_sigma: number;
  p10: number;
  p90: number;
  epistemic_gradients: number[];
  variance_shares: number[];
}

export interface CoupledSystemAnalysis {
  system_id: string;
  system_title: string;
  num_dofs: number;
  jacobian_nnz: number;
  cross_physics_nnz: number;
  initial_residual_l2: number;
  final_residual_l2: number;
  steady_newton_iters: number;
  directional_fd_jacobian_rel_err: number;
  adjoint_vs_tangent_max_rel_err: number;
  state: number[];
  design_p: number[];
  epistemic_theta: number[];
  objectives: number[];
  design_sensitivities: number[][];
  objective_uncertainties: CoupledObjectiveUncertainty[];
  conservation_audits: CoupledConservationAudit[];
  causal_tracks: CoupledAttributionTrack[];
}

export interface CoupledDistortionPoint {
  x_m: number;
  initial_amplitude_um: number;
  exit_amplitude_um: number;
  exit_half_wavelength_mm: number;
  optical_power_mdpt: number;
}

export interface FloatBathVisualFields {
  nx: number;
  ny: number;
  r_ny: number;
  x_m: number[];
  y_m: number[][];
  ribbon_edge_y_m: number[];
  ribbon_thickness_mm: number[];
  bath_depth_mm: number[][];
  u_tin_m_s: number[][];
  v_tin_m_s: number[][];
  tin_temp_c: number[][];
  glass_temp_c: number[][];
  roof_temp_c: number[][];
  glass_u_m_s: number[][];
  redox_film_um: number[][];
  top_roll_x_m: number[];
  coater_beam_y_m: number[];
  coater_beam_bow_mm: number[];
  varicose_points: CoupledDistortionPoint[];
  sinuous_points: CoupledDistortionPoint[];
}

export interface CoupledScenarioPreset {
  name: string;
  description: string;
  design_p: number[];
}

export interface CoupledSystemSummary {
  system_id: string;
  system_title: string;
  industry_sector: string;
  num_dofs: number;
  is_declarative_doc_system?: boolean;
  fields: CoupledFieldDescriptor[];
  design_parameters: CoupledDesignParameter[];
  epistemic_parameters: CoupledEpistemicParameter[];
  objectives: CoupledObjectiveDescriptor[];
  scenarios: CoupledScenarioPreset[];
}

export interface DeclarativeFieldProfile {
  name: string;
  symbol: string;
  unit: string;
  values: number[];
}

export interface DeclarativeSectionSummary {
  name: string;
  prop: string;
  mode: string;
  shape?: string;
  unit: string;
  min: number;
  max: number;
  mean: number;
  entry: number;
  exit: number;
  values: number[];
}

export interface DeclarativeObjectiveSummary {
  name: string;
  symbol: string;
  unit: string;
  kind: string;
  value: number;
}

export interface DeclarativeBindingSummary {
  target: string;
  attr: string;
  mean: number;
  min: number;
  max: number;
  lerp_expr?: string;
}

export interface DeclarativeSystemVisual {
  axis: string;
  nodes: number;
  stations: number[];
  fields: DeclarativeFieldProfile[];
  sections?: DeclarativeSectionSummary[];
  objectives?: DeclarativeObjectiveSummary[];
  bindings: DeclarativeBindingSummary[];
}

export interface CandleTransientFrame {
  step_index: number;
  time_s: number;
  phase_name: string;
  ignited: boolean;
  wick_temp_k: number;
  wax_pool_radius_mm: number;
  pyrolysis_rate_mg_s: number;
  flame_height_mm: number;
  peak_flame_temp_k: number;
  radiant_power_w: number;
  smoke_emission_ug_s: number;
  peak_updraft_m_s: number;
  flicker_phase_rad: number;
  lens_soot_thickness_nm?: number;
  lens_soot_mass_ug_cm2?: number;
  lens_transmittance_pct?: number;
  lens_soot_radius_mm?: number;
  r_flame_mm: number[];
  t_sheet_k: number[];
  y_oh_ppm: number[];
  fv_soot_ppm: number[];
  u_z_m_s: number[];
  z_mix: number[];
}

export interface SimulationRecapEvent {
  event_id: string;
  time_s: number;
  frame_index: number;
  title: string;
  regime_badge: string;
  summary: string;
  key_metric_label: string;
  key_metric_value: string;
}

export interface CandleFlameVisual {
  nz: number;
  z_mm: number[];
  focal_length_mm: number;
  lens_height_mm: number;
  lens_diameter_mm: number;
  defocus_mm: number;
  spot_radius_mm: number;
  optical_concentration: number;
  peak_solar_flux_kw_m2: number;
  absorbed_solar_power_w: number;
  ignition_delay_s: number;
  steady_pyrolysis_mg_s: number;
  flame_height_mm: number;
  flicker_freq_hz: number;
  stoichiometric_z: number;
  final_lens_soot_nm?: number;
  final_lens_transmittance_pct?: number;
  lens_soot_radial_r_mm?: number[];
  lens_soot_radial_nm?: number[];
  u_z_m_s: number[];
  u_r_entrain_m_s: number[];
  z_mix: number[];
  t_gas_k: number[];
  y_oh_ppm: number[];
  fv_soot_ppm: number[];
  q_rad_kw_m2: number[];
  r_flame_mm: number[];
  solar_beam_r_mm: number[];
  frames: CandleTransientFrame[];
  recap_events: SimulationRecapEvent[];
}

export interface CoupledSolveBundle {
  analysis: CoupledSystemAnalysis;
  constraints_pass_p50: boolean;
  constraints_pass_robust_p90: boolean;
  declarative_visual?: DeclarativeSystemVisual | null;
  float_bath_visual: FloatBathVisualFields | null;
  candle_flame_visual?: CandleFlameVisual | null;
  fsm_3d?: string | null;
  wall_ms: number;
}

export function describeDocCoupledSystem(doc: Document): CoupledSystemSummary | null {
  if (!doc.system_block) return null;
  return JSON.parse(w.describeDocCoupledSystem(JSON.stringify(doc))) as CoupledSystemSummary | null;
}

export function listCoupledSystems(doc?: Document): CoupledSystemSummary[] {
  const builtin = JSON.parse(w.listCoupledSystems()) as CoupledSystemSummary[];
  if (doc?.system_block) {
    try {
      const decl = describeDocCoupledSystem(doc);
      if (decl) {
        return [decl, ...builtin.filter((s) => s.system_id !== decl.system_id)];
      }
    } catch {
      // If the user's system block is mid-edit / invalid, still return the built-in catalogue
    }
  }
  return builtin;
}

export function solveCoupledSystem(
  systemId: string,
  designP: number[] = [],
  epistemicTheta: number[] = [],
  doc?: Document,
): CoupledSolveBundle {
  const raw =
    doc?.system_block && doc.system_block.id === systemId
      ? w.solveDocCoupledSystem(
          JSON.stringify(doc),
          JSON.stringify(designP),
          JSON.stringify(epistemicTheta),
        )
      : w.solveCoupledSystem(
          systemId,
          JSON.stringify(designP),
          JSON.stringify(epistemicTheta),
        );
  const res = JSON.parse(raw);
  if (res && typeof res === 'object' && 'error' in res) {
    throw new Error(String(res.error));
  }
  return res as CoupledSolveBundle;
}

export function solveDroneAntennaVnaWasm<TReport = unknown>(
  spec: unknown,
): { report: TReport; fsm_3d: string } {
  return JSON.parse(w.solveDroneAntennaVna(JSON.stringify(spec)));
}

export function optimiseDroneAntennaVnaWasm<TReport = unknown>(
  spec: unknown,
  maxIters = 8,
): {
  initial_report: TReport;
  optimised_report: TReport;
  iterations: number;
  fsm_3d: string;
} {
  return JSON.parse(w.optimiseDroneAntennaVna(JSON.stringify(spec), maxIters));
}

export function exportDroneTouchstoneS2pWasm(spec?: unknown): string {
  return w.exportDroneTouchstoneS2p(spec ? JSON.stringify(spec) : '');
}

export function parseTouchstoneVnaWasm<TReport = unknown>(text: string): TReport {
  return JSON.parse(w.parseTouchstoneVna(text));
}

export function compareVnaTracesWasm<TReport = unknown>(spec: unknown, touchstoneText: string): TReport {
  return JSON.parse(w.compareVnaTraces(JSON.stringify(spec), touchstoneText));
}

export function anchorDroneAntennaVnaWasm<TReport = unknown>(
  spec: unknown,
  touchstoneText: string,
  maxIters = 8,
): TReport {
  return JSON.parse(w.anchorDroneAntennaVna(JSON.stringify(spec), touchstoneText, maxIters));
}

// ---- Machine Twin (reusable CNC machine model + deflection compensation) ----

export interface MachineSection {
  kind: 'solid_box' | 'hollow_box' | 'composite_box';
  w?: number; h?: number;
  outer?: [number, number]; inner?: [number, number];
  wall?: number; wall_e?: number; fill_e?: number; fill_rho?: number;
}
export interface MachineBeam {
  length_mm: number; section: MachineSection; e_mpa: number; rho_g_cm3: number; count?: number;
}
export interface MachinePlant {
  name: string;
  envelope_mm: [number, number, number];
  gantry: { x_bridge: MachineBeam; y_beams: MachineBeam; z_ram_stiffness_n_um: number };
  rails: { stiffness_n_um: number; blocks_in_path: number };
  screws: { root_dia_mm: number; length_mm: number; e_mpa: number };
  spindle: { mass_kg: number; power_kw: number };
}
export interface MachineTool { diameter_mm: number; stickout_mm: number; e_mpa: number; flutes?: number }
export interface MachineCutting {
  kc_mpa: number; ap_mm: number; fz_mm: number; plunge_ap_mm: number; plunge_fz_mm: number;
  rpm?: number;
}
export interface ComplianceMap {
  nx: number; ny: number; envelope_mm: [number, number]; values: number[]; min: number; max: number;
}
export interface MachineMode { name: string; freq_hz: number; basis: string }
export type MachineCutMode = 'rapid' | 'air' | 'plunge' | 'slot_ramp' | 'slot' | 'climb' | 'conventional';
export interface MachineEngagementSummary {
  spindle_rpm: number;
  tooth_passing_hz: number;
  slot_ramp_moves: number;
  slot_moves: number;
  chatter_hazard_moves: number;
  open_step_chatter_moves: number;
  max_chatter_risk: number;
  max_open_step_chatter_risk: number;
  mean_open_woc_pct: number;
  climb_cutting_mm: number;
  conventional_cutting_mm: number;
  slot_cutting_mm: number;
  climb_frac_pct: number;
  conventional_frac_pct: number;
  bidirectional_nod_risk: boolean;
  mitigation_summary: string;
}
export interface CompPoint {
  x: number; y: number; z: number;
  deflection_um: number; residual_um: number;
  deflection_vec_um: [number, number, number]; residual_vec_um: [number, number, number];
  cutting: boolean;
  woc_frac?: number;
  chatter_risk?: number;
  cut_mode?: MachineCutMode;
}
export interface CompStats {
  uncomp_rms_um: number; uncomp_max_um: number; comp_rms_um: number; comp_max_um: number;
  improvement_pct: number; n_points: number; n_cutting: number;
}
export interface MachineThermalState {
  spindle_c: number; gantry_c: number; bed_c: number; screw_c: number;
  reference_c?: number; alpha_al?: number; alpha_steel?: number; spindle_len_mm?: number;
}
export interface MachineTwinResult {
  compliance_map: ComplianceMap;
  compliance_map_x: ComplianceMap;
  compliance_map_y: ComplianceMap;
  modes: MachineMode[];
  points: CompPoint[];
  compensated_gcode: string;
  stats: CompStats;
  loops: { precomp: string; thermal: string; capacitance: string };
  residual_floor_um: number;
  thermal_peak_um: number;
  engagement: MachineEngagementSummary;
}

export function machineTwinDefaultPlantWasm(): MachinePlant {
  return JSON.parse(w.machineTwinDefaultPlant());
}

export function machineTwinPresetConfigWasm(presetId: string): {
  plant: MachinePlant;
  tool: MachineTool;
  cutting: MachineCutting;
} {
  return JSON.parse(w.machineTwinPresetConfig(presetId));
}

export function solveMachineTwinWasm(
  plant: MachinePlant,
  tool: MachineTool,
  cutting: MachineCutting,
  gcodeText: string,
  modelErrorFrac = 0.15,
  mapNx = 41,
  mapNy = 41,
  thermal?: MachineThermalState | null,
): MachineTwinResult {
  return JSON.parse(
    w.solveMachineTwin(
      JSON.stringify(plant), JSON.stringify(tool), JSON.stringify(cutting), gcodeText,
      modelErrorFrac, mapNx, mapNy, thermal ? JSON.stringify(thermal) : '',
    ),
  );
}

export interface SphFluidSpec {
  scenario: string;
  auto_switch_regime: boolean;
  density_kg_m3: number;
  viscosity_pa_s: number;
  gas_density_kg_m3?: number;
  gas_viscosity_pa_s?: number;
  surface_tension_n_m: number;
  dgamma_dt_n_m_k: number;
  contact_angle_deg: number;
  characteristic_radius_mm: number;
  droplet_aspect_perturbation: number;
  tpms_lattice_kind: string;
  tpms_period_mm: number;
  tpms_solid_fraction: number;
  thermal_gradient_delta_k: number;
  gravity_m_s2: number;
  reservoir_height_mm: number;
  steps: number;
}

export interface RegimeZoneAllocation {
  zone_name: string;
  regime_code: string;
  regime_title: string;
  governing_operator: string;
  domain_fraction: number;
  local_re: number;
  local_we: number;
  local_oh: number;
  local_bo: number;
  switching_criterion: string;
}

export interface SpoutLipPourReport {
  spout_temp_c: number;
  glass_viscosity_pa_s: number;
  implicit_stiffness_speedup: number;
  equilibrium_ribbon_thickness_mm: number;
  spout_lip_height_mm: number;
  stagnation_saddle_x_mm: number;
  heel_wetback_length_mm: number;
  backflow_diversion_pct: number;
  rejected_surface_layer_mm: number;
  bad_glass_to_knurl_rejection_pct: number;
  knurl_selvedge_width_mm: number;
  spout_width_y_mm: number;
  centerline_reverse_velocity_mm_s: number;
  lateral_exit_velocity_mm_s: number;
  lateral_to_reverse_flux_ratio: number;
  heel_lateral_residence_time_s: number;
  cox_voinov_capillary_number: number;
  dynamic_contact_angle_deg: number;
  planform_3d_grid: [number, number, number, number, number, number][];
}

export interface PeregrineWallImpulsePoint {
  z_over_h: number;
  p_impulse_norm: number;
  u_flip_norm: number;
}

export interface PeregrineAirPocketPoint {
  time_ms: number;
  radius_over_r0: number;
  gauge_pressure_kpa: number;
}

export interface PeregrineAirEntrainmentReport {
  iribarren_number: number;
  breaker_type: string;
  plunging_jet_velocity_m_s: number;
  roller_circulation_m2_s: number;
  trapped_air_tube_radius_mm: number;
  turbulent_dissipation_m2_s3: number;
  hinze_bubble_radius_mm: number;
  entrained_air_void_fraction_pct: number;
  sauter_mean_bubble_diam_mm: number;
  brocchini_peregrine_regime: string;
  flip_through_jet_velocity_m_s: number;
  flip_through_amplification_ratio: number;
  peak_wall_impulse_pa_s: number;
  min_rebound_gauge_pressure_kpa: number;
  wall_impulse_profile: PeregrineWallImpulsePoint[];
  air_pocket_trace: PeregrineAirPocketPoint[];
}

export interface SphParticleSample {
  pos_mm: [number, number, number];
  vel_m_s: [number, number, number];
  normal: [number, number, number];
  pressure_pa: number;
  curvature_inv_mm: number;
  temperature_c: number;
  regime_code: string;
  is_free_surface: boolean;
  is_contact_line: boolean;
}

export interface SphTimeSeriesPoint {
  time_ms: number;
  droplet_aspect_strain: number;
  interior_pressure_pa: number;
  capillary_rise_mm: number;
  washburn_reference_mm: number;
  dambreak_surge_norm: number;
  fsi_baffle_pressure_kpa: number;
}

export interface SphSimulationReport {
  spec: SphFluidSpec;
  primary_regime_code: string;
  primary_regime_title: string;
  primary_governing_operator: string;
  regime_zones: RegimeZoneAllocation[];
  particle_count: number;
  smoothing_length_mm: number;
  dfsph_density_defect_rel: number;
  pairwise_momentum_drift_ns: number;
  sph_mean_curvature_inv_mm: number;
  exact_curvature_inv_mm: number;
  curvature_rel_error_pct: number;
  sph_laplace_pressure_pa: number;
  exact_laplace_pressure_pa: number;
  laplace_pressure_rel_error_pct: number;
  sph_rayleigh_period_ms: number;
  exact_rayleigh_period_ms: number;
  rayleigh_period_rel_error_pct: number;
  effective_pore_radius_mm: number;
  sph_capillary_rise_mm: number;
  exact_jurin_rise_mm: number;
  jurin_rise_rel_error_pct: number;
  tpms_capillary_retention_pa: number;
  tpms_permeability_mm2: number;
  reynolds_number: number;
  bond_number: number;
  capillary_number: number;
  weber_number: number;
  ohnesorge_number: number;
  marangoni_number: number;
  marangoni_surface_velocity_m_s: number;
  density_ratio_l_over_g: number;
  viscosity_ratio_l_over_g: number;
  peak_fsi_impact_pressure_kpa: number;
  total_fsi_baffle_force_n: number;
  fsi_root_bending_moment_n_mm: number;
  spout_lip_report: SpoutLipPourReport;
  peregrine_air_report: PeregrineAirEntrainmentReport;
  time_series: SphTimeSeriesPoint[];
  particles: SphParticleSample[];
}

export function solveFreeSurfaceSphWasm(
  spec?: Partial<SphFluidSpec>,
): { report: SphSimulationReport; fsm_3d: string; wall_ms: number } {
  return JSON.parse(w.solveFreeSurfaceSph(spec ? JSON.stringify(spec) : ''));
}

export interface GerrisTestCaseResult {
  id: string;
  gerris_slug: string;
  title: string;
  regime_code: string;
  citation: string;
  closed_form_equation: string;
  metric_name: string;
  analytic_reference: number;
  fieldsmith_measured: number;
  unit: string;
  rel_error_pct: number;
  tolerance_pct: number;
  secondary_summary: string;
  passed: boolean;
  profile_samples: [number, number, number][];
}

export interface EggersPinchoffPoint {
  z_over_lambda: number;
  h_initial_over_r0: number;
  h_pinchoff_over_r0: number;
  axial_velocity_norm: number;
  curvature_r0: number;
}

export interface GerrisTestSuiteReport {
  total_tests: number;
  passed_tests: number;
  all_passed: boolean;
  max_rel_error_pct: number;
  cases: GerrisTestCaseResult[];
  eggers_pinchoff_profile?: EggersPinchoffPoint[];
  eggers_satellite_drop_radius_over_r0?: number;
  eggers_min_neck_radius_over_r0?: number;
}

export function runGerrisTestSuiteWasm(
  gridN?: number,
  laplaceNumber?: number,
): GerrisTestSuiteReport {
  return JSON.parse(w.runGerrisTestSuite(gridN, laplaceNumber));
}

export interface SpuriousEddyBenchmarkSpec {
  droplet_radius_mm: number;
  resolution_d_over_dx: number;
  laplace_number: number;
  density_kg_m3: number;
  surface_tension_n_m: number;
  stencil_anisotropy: number;
  active_scheme: string;
}

export interface SpuriousEddySchemeResult {
  scheme_code: string;
  scheme_title: string;
  citation: string;
  basis_formula: string;
  theoretical_order: string;
  measured_convergence_order: number;
  mean_curvature_inv_mm: number;
  mean_curvature_bias_pct: number;
  rms_curvature_noise_dimless: number;
  peak_to_peak_curvature_dimless: number;
  quadrupolar_m4_amplitude: number;
  curl_vorticity_source_n_m3: number;
  max_eddy_velocity_m_s: number;
  parasitic_capillary_number: number;
  parasitic_reynolds_number: number;
  max_eddy_vorticity_inv_s: number;
  eddy_kinetic_energy_j: number;
  eddy_to_surface_energy_ratio: number;
  eddy_vortex_cell_count: number;
  azimuthal_profile: [number, number, number][];
  convergence_samples: [number, number, number][];
}

export interface SpuriousEddyBenchmarkReport {
  spec: SpuriousEddyBenchmarkSpec;
  exact_curvature_inv_mm: number;
  exact_laplace_pressure_pa: number;
  dynamic_viscosity_pa_s: number;
  ohnesorge_number: number;
  viscous_relaxation_time_s: number;
  capillary_wave_time_s: number;
  voxel_to_pratt_suppression_ratio: number;
  parabolic_to_pratt_suppression_ratio: number;
  schemes: SpuriousEddySchemeResult[];
  active_eddy_field_grid: [number, number, number, number, number, number][];
}

export function runSpuriousEddyBenchmarkWasm(
  spec?: Partial<SpuriousEddyBenchmarkSpec>,
): SpuriousEddyBenchmarkReport {
  return JSON.parse(w.runSpuriousEddyBenchmark(spec ? JSON.stringify(spec) : ''));
}

// ---- unified contracts, 3D parameter sensitivities & SDF channel operator (V63) ----

export interface AssertOutcome {
  label: string;
  metric: string;
  target: string;
  tolerance: string;
  unit: string;
  value: number;
  error_or_margin: string;
  passed: boolean;
}

export interface VerificationReport {
  total: number;
  passed: number;
  failed: number;
  all_passed: boolean;
  outcomes: AssertOutcome[];
}

export function verifyFsmContracts(docOrFsm: Document | string, dofs?: number): VerificationReport {
  const payload = typeof docOrFsm === 'string' ? docOrFsm : JSON.stringify(docOrFsm);
  return JSON.parse(w.verifyFsmContracts(payload, dofs));
}

export interface CaseSensitivity {
  case: string;
  d_compliance: number;
  rel_compliance: number;
  d_max_displacement: number;
  d_max_vm_elem: number;
  d_max_temp?: number | null;
  d_yield_utilization?: number | null;
  d_buckling_utilization?: number | null;
  d_max_layer_peel?: number | null;
}

export interface ParameterSensitivity {
  param: string;
  nominal: number;
  step: number;
  scheme: string;
  d_mass_g: number;
  rel_mass: number;
  d_solid_mass_g?: number | null;
  d_overhang_fraction?: number | null;
  d_max_overhang_deg?: number | null;
  d_modes_hz?: number[];
  rel_modes?: number[];
  cases: CaseSensitivity[];
}

export interface SensitivityReport {
  method: string;
  solves_run: number;
  h: number;
  nodes: number;
  elements: number;
  baseline_mass_g: number;
  baseline_solid_mass_g?: number | null;
  baseline_overhang_fraction?: number | null;
  baseline_max_overhang_deg?: number | null;
  baseline_compliance: [string, number][];
  baseline_modes_hz?: number[];
  parameters: ParameterSensitivity[];
  elapsed_ms: number;
}

export function computeFsmSensitivities(
  docOrFsm: Document | string,
  params?: string[],
  dofs?: number,
): SensitivityReport {
  const payload = typeof docOrFsm === 'string' ? docOrFsm : JSON.stringify(docOrFsm);
  const paramsJson = params && params.length > 0 ? JSON.stringify(params) : undefined;
  return JSON.parse(w.computeFsmSensitivities(payload, paramsJson, dofs));
}

export type OptObjective =
  | 'mass_g'
  | 'compliance'
  | 'max_vm_elem'
  | 'max_displacement'
  | 'max_temp'
  | 'max_mode_1_hz'
  | 'max_layer_peel'
  | 'overhang_fraction';

export interface OptimiseSpec {
  objective?: OptObjective;
  params?: string[];
  bounds?: Record<string, [number, number]>;
  max_iters?: number;
  dofs?: number;
  h?: number;
}

export interface OptParamSummary {
  param: string;
  initial: number;
  final_value: number;
  min_bound: number;
  max_bound: number;
  delta_pct: number;
}

export interface OptIterationRecord {
  iter: number;
  objective: number;
  max_violation: number;
  all_passed: boolean;
  params: [string, number][];
  step_alpha: number;
}

export interface OptimisationReport {
  objective: OptObjective;
  objective_unit: string;
  method: string;
  sensitivity_method: string;
  iterations: number;
  solves_run: number;
  converged: boolean;
  initial_objective: number;
  final_objective: number;
  objective_change_pct: number;
  initial_verification: VerificationReport;
  final_verification: VerificationReport;
  parameters: OptParamSummary[];
  history: OptIterationRecord[];
  optimised_fsm: string;
  h: number;
  elapsed_ms: number;
}

export interface OptimiseBundle {
  report: OptimisationReport;
  doc: Document;
}

export function optimiseFsmDocument(
  docOrFsm: Document | string,
  spec?: OptimiseSpec,
): OptimiseBundle {
  const payload = typeof docOrFsm === 'string' ? docOrFsm : JSON.stringify(docOrFsm);
  const specJson = spec ? JSON.stringify(spec) : undefined;
  const res: OptimiseBundle = JSON.parse(w.optimiseFsmDocument(payload, specJson));
  withLetTables(res.doc);
  return res;
}

export interface UqSpec {
  uncertainties?: UncertaintySpec[];
  metrics?: string[];
  dofs?: number;
  h?: number;
}

export interface UqContributor {
  param: string;
  label: string;
  nominal: number;
  sigma: number;
  unit?: string;
  sensitivity: number;
  std_contribution: number;
  variance_share: number;
}

export interface UqMetricSummary {
  metric: string;
  unit?: string;
  p50: number;
  std_dev: number;
  p10: number;
  p90: number;
  contributors: UqContributor[];
}

export interface UqReport {
  method: string;
  solves_run: number;
  h: number;
  nodes: number;
  elements: number;
  inputs: UncertaintySpec[];
  metrics: UqMetricSummary[];
  elapsed_ms: number;
}

export function computeFsmUq(docOrFsm: Document | string, spec?: UqSpec): UqReport {
  const payload = typeof docOrFsm === 'string' ? docOrFsm : JSON.stringify(docOrFsm);
  const specJson = spec ? JSON.stringify(spec) : undefined;
  return JSON.parse(w.computeFsmUq(payload, specJson)) as UqReport;
}

export interface CalibrateSpec {
  params?: string[];
  observations?: ObserveSpec[];
  priors?: UncertaintySpec[];
  bounds?: Record<string, [number, number]>;
  max_iters?: number;
  dofs?: number;
  h?: number;
}

export interface CalibratedParamSummary {
  param: string;
  label: string;
  unit?: string;
  prior_mean: number;
  prior_sigma: number;
  posterior_mean: number;
  posterior_sigma: number;
  posterior_p10: number;
  posterior_p90: number;
  sigma_reduction_pct: number;
  shift_in_prior_sigmas: number;
  lower_bound: number;
  upper_bound: number;
}

export interface ObservationFitSummary {
  label: string;
  metric: string;
  unit?: string;
  measured: number;
  obs_sigma: number;
  prior_prediction: number;
  posterior_prediction: number;
  prior_pred_sigma: number;
  posterior_pred_sigma: number;
  normalized_residual_z: number;
}

export interface CalibrationIteration {
  iter: number;
  map_cost: number;
  chi2_obs: number;
  chi2_prior: number;
  damping_lambda: number;
  step_norm_z: number;
  params: Record<string, number>;
}

export interface CalibrationReport {
  method: string;
  sensitivity_method: string;
  iterations: number;
  solves_run: number;
  converged: boolean;
  h: number;
  initial_cost: number;
  final_cost: number;
  chi2_obs: number;
  chi2_prior: number;
  reduced_chi2: number;
  parameters: CalibratedParamSummary[];
  observations: ObservationFitSummary[];
  posterior_correlation: number[][];
  history: CalibrationIteration[];
  initial_verification: VerificationReport;
  final_verification: VerificationReport;
  calibrated_fsm: string;
  elapsed_ms: number;
}

export interface CalibrateBundle {
  report: CalibrationReport;
  doc: Document;
}

export function calibrateFsmDocument(
  docOrFsm: Document | string,
  spec?: CalibrateSpec,
): CalibrateBundle {
  const payload = typeof docOrFsm === 'string' ? docOrFsm : JSON.stringify(docOrFsm);
  const specJson = spec ? JSON.stringify(spec) : undefined;
  const res: CalibrateBundle = JSON.parse(w.calibrateFsmDocument(payload, specJson));
  withLetTables(res.doc);
  return res;
}

export interface ChannelFlowSpec {
  axis: 'x' | 'y' | 'z' | 'r';
  passage_mode: 'auto' | 'interior_void' | 'solid_core' | 'porous_fill';
  node_id?: string | null;
  stations: number;
  span_mm?: [number, number] | null;
  slice_h_mm?: number | null;
  mass_flow_kg_s: number;
  density_kg_m3: number;
  viscosity_pa_s: number;
  conductivity_w_m_k: number;
  cp_j_kg_k: number;
  roughness_mm: number;
  inlet_pressure_mpa: number;
  inlet_temp_c: number;
  wall_temp_c: number;
}

export interface ChannelStation {
  s_mm: number;
  passage_count: number;
  area_mm2: number;
  wetted_perimeter_mm: number;
  hydraulic_diameter_mm: number;
  velocity_m_s: number;
  reynolds: number;
  friction_factor: number;
  nusselt: number;
  h_conv_w_m2_k: number;
  h_fsm_per_mm: number;
  static_pressure_mpa: number;
  bulk_temp_c: number;
  wall_temp_c: number;
  normal_disp_mm?: number;
  fill_rho?: number | null;
  porosity?: number | null;
  permeability_mm2?: number | null;
  forchheimer_beta_per_mm?: number | null;
  wetted_area_per_mm?: number | null;
}

export interface ChannelProfileReport {
  axis: 'x' | 'y' | 'z' | 'r';
  passage_mode?: 'auto' | 'interior_void' | 'solid_core' | 'porous_fill';
  slice_h_mm: number;
  length_mm: number;
  min_area_mm2: number;
  max_area_mm2: number;
  mean_hydraulic_diameter_mm: number;
  viscous_pressure_drop_mpa: number;
  outlet_pressure_mpa: number;
  outlet_temp_c: number;
  mean_h_conv_w_m2_k: number;
  mean_h_fsm_per_mm: number;
  mean_pressure_mpa: number;
  mean_bulk_temp_c: number;
  total_heat_transfer_w: number;
  mean_fill_rho?: number | null;
  mean_porosity?: number | null;
  mean_permeability_mm2?: number | null;
  mean_wetted_area_per_mm?: number | null;
  stations: ChannelStation[];
}

export interface ChannelFixedPointIter {
  iter: number;
  max_wall_delta_c: number;
  rms_wall_delta_c: number;
  aitken_omega: number;
  q_1d_w: number;
  q_3d_w: number;
  outlet_temp_c: number;
  pressure_drop_kpa: number;
  max_normal_disp_um: number;
}

export interface CoupledChannelResult {
  region: string;
  thermal_case: string;
  pressure_case?: string | null;
  fixed_point: boolean;
  compliance_feedback: boolean;
  converged: boolean;
  iterations: number;
  tol_c: number;
  final_wall_residual_c: number;
  q_1d_w: number;
  q_3d_w: number;
  energy_balance_rel_err: number;
  initial_wall_max_c: number;
  converged_wall_max_c: number;
  converged_wall_mean_c: number;
  max_clearance_change_um: number;
  residual_history: ChannelFixedPointIter[];
  profile: ChannelProfileReport;
}

export interface ChannelAnalyzeResult {
  report: ChannelProfileReport;
  bound_region?: string | null;
  fixed_point?: CoupledChannelResult | null;
  doc?: Document | null;
}

export function analyzeFsmChannel(
  docOrFsm: Document | string,
  spec?: Partial<ChannelFlowSpec> & {
    bind_region?: string;
    thermal_case?: string;
    pressure_case?: string;
    fixed_point?: boolean;
    tol_c?: number;
    max_iters?: number;
    compliance_feedback?: boolean;
    dofs?: number;
    persist_channel?: boolean;
  },
): ChannelAnalyzeResult {
  const payload = typeof docOrFsm === 'string' ? docOrFsm : JSON.stringify(docOrFsm);
  const res = JSON.parse(w.analyzeFsmChannel(payload, spec ? JSON.stringify(spec) : '')) as ChannelAnalyzeResult;
  if (res.doc) withLetTables(res.doc);
  return res;
}

// ---- Parametric 2D Sketch Solver & Authoritative DocCommand Reducer ------------------

let cachedSketchPresets: SketchPresetMeta[] | null = null;

export function sketchPresets(): SketchPresetMeta[] {
  if (!cachedSketchPresets) {
    cachedSketchPresets = JSON.parse(w.sketchPresets()) as SketchPresetMeta[];
  }
  return structuredClone(cachedSketchPresets);
}

export function solveSketch(sketch: ParametricSketch, doc?: Document): SketchSolveReport {
  return JSON.parse(
    w.solveSketch(JSON.stringify(sketch), doc ? JSON.stringify(doc) : ''),
  ) as SketchSolveReport;
}

export function expandSketchMacro(
  sketch: ParametricSketch,
  macro: SketchMacro | SketchMacro[],
): ParametricSketch {
  return JSON.parse(
    w.expandSketchMacro(JSON.stringify(sketch), JSON.stringify(macro)),
  ) as ParametricSketch;
}

export function syncSketchFeatures(doc: Document): Document {
  const updated = JSON.parse(w.syncSketchFeatures(JSON.stringify(doc))) as Document;
  return withLetTables(updated);
}

export function applyDocCommand(
  doc: Document,
  cmd: DocCommand,
): { doc: Document; outcome: DocCommandOutcome } {
  const res = JSON.parse(
    w.applyDocCommand(JSON.stringify(doc), JSON.stringify(cmd)),
  ) as { doc: Document; outcome: DocCommandOutcome };
  withLetTables(res.doc);
  return res;
}

export function evaluateFixingEnvelopeWasm(
  input: Record<string, unknown>,
  doc?: Document,
): Record<string, unknown> {
  return JSON.parse(
    w.evaluateFixingEnvelope(doc ? JSON.stringify(doc) : '', JSON.stringify(input)),
  ) as Record<string, unknown>;
}

export function fitFixingFailureDistributionWasm(
  samples: Record<string, unknown>[],
  targetPf: number,
): Record<string, unknown> {
  return JSON.parse(
    w.fitFixingFailureDistribution(JSON.stringify(samples), targetPf),
  ) as Record<string, unknown>;
}

export function evaluateFixingSnapFitWasm(
  nominalDMm: number,
  engagementLengthMm: number,
  substrateMaterial: string,
  muJoint: number,
  doc?: Document,
): Record<string, unknown> {
  return JSON.parse(
    w.evaluateFixingSnapFit(
      doc ? JSON.stringify(doc) : '',
      nominalDMm,
      engagementLengthMm,
      substrateMaterial,
      muJoint,
    ),
  ) as Record<string, unknown>;
}

export function evaluateFixingBenchmarksWasm(
  input: Record<string, unknown>,
  samples: Record<string, unknown>[] | undefined,
  targetPf: number,
): Record<string, unknown>[] {
  return JSON.parse(
    w.evaluateFixingBenchmarks(
      JSON.stringify(input),
      samples && samples.length > 0 ? JSON.stringify(samples) : '',
      targetPf,
    ),
  ) as Record<string, unknown>[];
}

export function inspectFixingStackWasm(
  doc: Document,
  selectedNodeId: string,
): Record<string, unknown> | null {
  return JSON.parse(
    w.inspectFixingStack(JSON.stringify(doc), selectedNodeId),
  ) as Record<string, unknown> | null;
}

export function isClinchingDocWasm(doc: Document): boolean {
  if (!isWasmLoaded()) return false;
  return w.isClinchingDoc(JSON.stringify(doc));
}

export function extractClinchingSpecWasm(doc: Document): Record<string, unknown> {
  return JSON.parse(w.extractClinchingSpec(JSON.stringify(doc))) as Record<string, unknown>;
}

export function evaluateClinchingPointWasm(
  spec: Record<string, unknown>,
  xOverrideMm?: number,
): Record<string, unknown> {
  return JSON.parse(
    w.evaluateClinchingPoint(
      JSON.stringify(spec),
      xOverrideMm !== undefined && Number.isFinite(xOverrideMm) ? xOverrideMm : Number.NaN,
    ),
  ) as Record<string, unknown>;
}

export function analyzeClinchingWindowWasm(
  spec: Record<string, unknown>,
): Record<string, unknown> {
  return JSON.parse(w.analyzeClinchingWindow(JSON.stringify(spec))) as Record<string, unknown>;
}

export function solveTransientFsmWasm(
  fsmText: string,
  opts: { dofs?: number; h?: number; tEndS?: number; steps?: number; tInitC?: number } = {},
): TransientCaseReport[] {
  return JSON.parse(
    w.solveTransientFsm(fsmText, opts.dofs, opts.h, opts.tEndS, opts.steps, opts.tInitC),
  ) as TransientCaseReport[];
}



