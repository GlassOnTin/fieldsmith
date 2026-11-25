//! The Fieldsmith document model.
//!
//! Units are fixed: millimetres, newtons, megapascals, tonnes, seconds (a self-consistent
//! system: 1 N = 1 t·mm/s², 1 MPa = 1 N/mm²). Display units are a UI concern only.

use serde::{Deserialize, Serialize};

/// A complete Fieldsmith document: geometry, analysis setup, fill and output settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Document {
    pub name: String,
    /// The model: an ordered group of shapes. The part is whatever the root group evaluates to.
    pub root: Vec<Node>,
    pub regions: Vec<Region>,
    pub supports: Vec<Support>,
    /// Unilateral Signorini boundary contacts (`contact <id> <region> ...`), evaluated with
    /// active-set / semi-smooth Newton normal complementarity (`u · n - gap ≤ 0, p_n ≥ 0`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contacts: Vec<Contact>,
    /// Closed-form Hertzian line or spherical-point bearing contacts (`hertz <id> ...`),
    /// evaluated against target/indenter elastic moduli and yield/brinelling allowables.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hertz_contacts: Vec<HertzContact>,
    pub loads: Vec<Load>,
    /// Fixed boundary temperatures (°C), placed like loads: one region, one value,
    /// one thermal case. See [`Temperature`].
    #[serde(default)]
    pub temperatures: Vec<Temperature>,
    /// Convective (Robin) boundaries, placed like temperatures: one region, the heat-
    /// transfer coefficient `h` and the ambient temperature `t_inf`, one thermal case.
    /// See [`Convection`].
    #[serde(default)]
    pub convections: Vec<Convection>,
    /// Prescribed surface heat fluxes (Neumann), placed like convections: one region,
    /// the signed flux `q`, one thermal case. See [`HeatFlux`].
    #[serde(default)]
    pub heat_fluxes: Vec<HeatFlux>,
    /// Named scalar parameters (`let w = 4`) in source order, with the values the
    /// parser evaluated. See [`Let`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lets: Vec<Let>,
    /// Records where a `let` expression was consumed by a statement, so re-prints keep
    /// the link (`size=(100, 2 * wall_t, …)`) and edits of a driven number can refuse
    /// in favour of the driving let. See [`Consumer`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub consumed: Vec<Consumer>,
    /// Material id from the library (see [`crate::materials`]) or a custom material id.
    pub material: String,
    pub custom_materials: Vec<crate::materials::Material>,
    pub fill: Option<Fill>,
    /// Optional macroscopic Darcy–Forchheimer porous-media flow & two-stream TPMS conjugate
    /// heat-exchanger specification (`hx inlet=<region> outlet=<region> mdot=<kg/s> ...`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hx: Option<HxSpec>,
    pub solve: SolveSettings,
    /// Optional explicit reduced-order coupled system ID bound to this document
    /// (`coupled <system_id>`). Replaces filename/let heuristics with a typed declaration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coupled_system: Option<String>,
    /// Executable verification assertions (`assert ...` or `# @assert:`), preserved across
    /// `.fsm` parse/print round-trips and evaluated by `QuestionSpec::Verify`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asserts: Vec<crate::fsm::LiterateAssert>,
    /// Epistemic / manufacturing parameter uncertainties (`uncertainty ...`), propagated
    /// through the 3D discrete adjoint (`QuestionSpec::Uq`) and robust quantile contracts
    /// (`p90.<metric>`, `p10.<metric>`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uncertainties: Vec<UncertaintySpec>,
    /// Empirical bench / test-rig sensor observations (`observe ...`), fused with priors
    /// via 3D adjoint Gauss–Newton Bayesian MAP calibration (`QuestionSpec::Calibrate`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub observations: Vec<ObserveSpec>,
    /// Parametric 2D sketches (`sketch <id> ... { ... }`), preserved across `.fsm` and JSON
    /// round-trips so interactive edits and `let` sweeps re-solve from constraint truth.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sketches: Vec<crate::sketch::ParametricSketch>,
    /// Provenance bindings from 3D features (`extrude` / `revolve`) back to their driving
    /// `ParametricSketch` (`sketchfeature <id> sketch=<sketch_id> ...`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sketch_features: Vec<crate::sketch::SketchFeatureBinding>,
    /// Optional composable 0D/1D coupled-equation block (`system <id> ... { ... }`) compiled
    /// with Dual-Number AD and projected onto `.fsm` `let`s and 3D boundary conditions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_block: Option<crate::system::DeclarativeSystem>,
    /// Optional CNC machine digital-twin spec (`machine preset=… gcode="path"`), solved by the
    /// reduced-order machine model + deflection pre-compensation engine in core.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_block: Option<MachineSpec>,
    /// Optional 1D SDF / graded-TPMS channel <-> 3D P2 thermo-elastic coupling specification
    /// (`channel region=<id> axis=z|r|x|y mode=auto|interior_void|solid_core|porous_fill ...`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<ChannelCouplingSpec>,
}

impl Default for Document {
    fn default() -> Self {
        Self {
            name: "Untitled".into(),
            root: Vec::new(),
            regions: Vec::new(),
            supports: Vec::new(),
            contacts: Vec::new(),
            hertz_contacts: Vec::new(),
            loads: Vec::new(),
            temperatures: Vec::new(),
            convections: Vec::new(),
            heat_fluxes: Vec::new(),
            lets: Vec::new(),
            consumed: Vec::new(),
            material: "petg".into(),
            custom_materials: Vec::new(),
            fill: None,
            hx: None,
            solve: SolveSettings::default(),
            coupled_system: None,
            asserts: Vec::new(),
            uncertainties: Vec::new(),
            observations: Vec::new(),
            sketches: Vec::new(),
            sketch_features: Vec::new(),
            system_block: None,
            machine_block: None,
            channel: None,
        }
    }
}

/// Epistemic or manufacturing parameter uncertainty (`uncertainty "<label>" param="<addr>" std=<σ> | cv=<c>`).
///
/// Propagated through the 3D discrete adjoint (`QuestionSpec::Uq`) and robust quantile contracts
/// (`p90.<metric>`, `p10.<metric>`) in `O(1)` linear FEA solves regardless of parameter count.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UncertaintySpec {
    #[serde(default)]
    pub label: String,
    pub param: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub std: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cv: Option<f64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub unit: String,
}

impl UncertaintySpec {
    /// Effective 1-σ standard deviation at `nominal`, combining additive `std` and relative
    /// coefficient of variation `cv · |nominal|` in quadrature when both are specified.
    pub fn effective_sigma(&self, nominal: f64) -> f64 {
        let s_abs = self.std.unwrap_or(0.0).max(0.0);
        let s_rel = self.cv.unwrap_or(0.0).max(0.0) * nominal.abs();
        match (self.std.is_some(), self.cv.is_some()) {
            (true, false) => s_abs,
            (false, true) => s_rel,
            (true, true) => s_abs.hypot(s_rel),
            (false, false) => 0.0,
        }
    }

    /// Derivative `∂σ_eff / ∂nominal` when `nominal` is also an active design parameter.
    pub fn effective_sigma_deriv(&self, nominal: f64) -> f64 {
        let cv = self.cv.unwrap_or(0.0).max(0.0);
        if cv <= 0.0 || nominal == 0.0 {
            return 0.0;
        }
        if self.std.is_some() {
            let sig = self.effective_sigma(nominal);
            if sig > 1e-30 {
                (cv * cv * nominal) / sig
            } else {
                0.0
            }
        } else {
            cv * nominal.signum()
        }
    }
}

/// Empirical bench or test-stand sensor reading (`observe "<label>" metric="<metric>" measured=<y> std=<σ> [unit="..."]`).
///
/// Paired with [`UncertaintySpec`] (or `system` `epistemic` priors) in `QuestionSpec::Calibrate`
/// to infer the Maximum-A-Posteriori (MAP) parameter vector and Laplace posterior covariance.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ObserveSpec {
    #[serde(default)]
    pub label: String,
    pub metric: String,
    pub measured: f64,
    pub std: f64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub unit: String,
}

/// A named scalar parameter: `let wall_t = 4` or `let bolt_pitch = 2 * wall_t + 2`.
/// `expr` is the canonical expression text the printer keeps (so re-prints keep the
/// link, and [`crate::param`] can re-evaluate it); `value` is what the parser
/// evaluated — downstream statements never see the expression, only the number.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Let {
    pub name: String,
    pub expr: String,
    pub value: f64,
}

/// One expression consumption: statement `target`'s attribute `attr` (with a component
/// index for vector attributes) holds `expr`, so its current number derives from the
/// lets it names. There is no stored value here — the number always lives on, and edits
/// always target, the statement itself; consumers only record which numbers read which
/// expressions.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Consumer {
    pub target: String,
    pub attr: String,
    pub comp: Option<usize>,
    pub expr: String,
}

/// How a node combines with everything before it in its group.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Op {
    #[default]
    Add,
    Subtract,
    Intersect,
}

/// Rigid placement: `world = R · local + translate`, with `R = Rz · Ry · Rx` (degrees).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct Transform {
    pub translate: [f64; 3],
    pub rotate: [f64; 3],
}

impl Transform {
    pub fn is_identity(&self) -> bool {
        self.translate == [0.0; 3] && self.rotate == [0.0; 3]
    }
}

/// A node in the model tree.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Node {
    /// Unique, stable identifier (also the display name). `[A-Za-z_][A-Za-z0-9_]*`.
    pub id: String,
    pub op: Op,
    /// Blend (fillet) radius in mm used when combining with the preceding nodes. 0 = sharp.
    pub blend: f64,
    pub suppressed: bool,
    pub transform: Transform,
    /// This volume's material id when the document assigns it one (`material <id> on
    /// <node>`); `None` takes the document material. Structural additive volumes with an
    /// explicit material evaluate with their per-volume properties (`E`, `yield`, `α`, `k`,
    /// `density`) in `fieldsmith-core`, `role=fluid` volumes are excluded from the solid
    /// structural mesh, and labels travel with the 3MF export. `validate` refuses unknown ids.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material: Option<String>,
    /// This volume's render colour as canonical `#RRGGBB` or `#RRGGBBAA` (`color <hex> on
    /// <node>`). Display colour only — the 3MF spec says the same of its `displaycolor`: it
    /// never affects the solve or what is printed. `validate` refuses malformed hex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    pub kind: NodeKind,
}

/// Canonicalise a text colour: optional `#`, then exactly 6 or 8 hex digits, stored
/// uppercase with the `#`. `None` when the input is anything else.
pub fn canonical_color(input: &str) -> Option<String> {
    let digits = input.strip_prefix('#').unwrap_or(input);
    if !(digits.len() == 6 || digits.len() == 8) || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Some(format!("#{}", digits.to_ascii_uppercase()))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum NodeKind {
    /// Centred box. `round` rounds all edges.
    Box {
        size: [f64; 3],
        round: f64,
    },
    /// Cylinder along local Z, centred. `round` rounds both rims.
    Cylinder {
        radius: f64,
        height: f64,
        round: f64,
    },
    Sphere {
        radius: f64,
    },
    /// Capsule along local Z; `length` is the distance between the two cap centres.
    Capsule {
        radius: f64,
        length: f64,
    },
    /// Torus in the local XY plane.
    Torus {
        major: f64,
        minor: f64,
    },
    /// Closed 2D profile in local XY, extruded symmetrically along Z.
    Extrude {
        profile: Vec<ProfileVertex>,
        height: f64,
    },
    /// Closed 2D meridian profile in local (R, Z), revolved around local Z by `angle` degrees (default 360).
    Revolve {
        profile: Vec<ProfileVertex>,
        angle: f64,
    },
    Group {
        children: Vec<Node>,
        modifiers: Vec<Modifier>,
    },
    /// A voxel signed-distance field imported from an external mesh (GLB / STL / OBJ). The
    /// heavy grid travels in the `.fsmz` sidecar keyed by `hash`; the document keeps only
    /// provenance and the summary of the import report. Units and up-axis were baked into
    /// the grid at import, so the node carries no transform of its own beyond `transform`.
    Mesh {
        /// Source file path as imported (provenance only; never reloaded from).
        src: String,
        /// hex fnv1a64 of the source mesh content + baked placement; matches the sidecar
        /// entry `dist`/`patch` are loaded from.
        hash: String,
        /// Interpretation of the source's raw units: `mm`, `cm`, `m` or `in`.
        units: String,
        /// Up-axis correction applied to the source coordinates: `y` (rotate +90° about X)
        /// or `z` (none).
        up: String,
        /// Requested voxel spacing in mm at import; the baked grid may be coarser if the
        /// cell budget required it.
        voxel: f64,
        /// Baked axis-aligned bounds in mm: `[xmin, ymin, zmin, xmax, ymax, zmax]`.
        bbox: [f64; 6],
        /// Import-report summary.
        tris: u32,
        patches: u32,
        open_edges: u32,
    },
    /// Region-driven extension of an imported mesh (goal M6): the cells of the named
    /// region's mesh-patch selectors are swept along `dir` for `len` millimetres as one
    /// solid, which combines with its siblings through this node's `op`. The swept grid is
    /// compiled into a synthetic mesh field keyed by an input hash of the parent mesh and
    /// these parameters; the node stores nothing about it beyond this record.
    Extend {
        /// Region whose mesh-patch selectors feed the sweep.
        region: String,
        /// Sweep direction in mm (length is separate, so this need not be unit length).
        dir: [f64; 3],
        /// Sweep length in mm along `dir`, measured along its unit direction.
        len: f64,
    },
}

/// A profile vertex. `bulge` describes the segment *leaving* this vertex:
/// 0 = straight line, otherwise `tan(θ/4)` of the arc's included angle (positive = counter-clockwise).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProfileVertex {
    pub x: f64,
    pub y: f64,
    pub bulge: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Axis {
    X,
    Y,
    Z,
}

impl Axis {
    pub fn index(self) -> usize {
        match self {
            Axis::X => 0,
            Axis::Y => 1,
            Axis::Z => 2,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Axis::X => "x",
            Axis::Y => "y",
            Axis::Z => "z",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ShellSide {
    Inside,
    Outside,
    Centre,
}

/// Modifiers apply, in order, to a group's combined result in the group's local frame.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Modifier {
    Shell {
        thickness: f64,
        side: ShellSide,
    },
    Offset {
        distance: f64,
    },
    /// Keeps the original and adds its reflection in the plane `axis = 0`.
    Mirror {
        axis: Axis,
    },
    /// `count` copies, each displaced by `step` from the previous one.
    Linear {
        count: u32,
        step: [f64; 3],
    },
    /// `count` copies rotated about `axis` through the origin. `angle` = 360 spreads evenly.
    Circular {
        count: u32,
        axis: Axis,
        angle: f64,
    },
}

/// Faces a region selector can refer to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Face {
    /// Every surface of the shape.
    All,
    Px,
    Nx,
    Py,
    Ny,
    Pz,
    Nz,
    /// Cylindrical / profile side wall.
    Side,
    Top,
    Bottom,
}

impl Face {
    pub const ALL: [Face; 10] = [
        Face::All,
        Face::Px,
        Face::Nx,
        Face::Py,
        Face::Ny,
        Face::Pz,
        Face::Nz,
        Face::Side,
        Face::Top,
        Face::Bottom,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Face::All => "all",
            Face::Px => "px",
            Face::Nx => "nx",
            Face::Py => "py",
            Face::Ny => "ny",
            Face::Pz => "pz",
            Face::Nz => "nz",
            Face::Side => "side",
            Face::Top => "top",
            Face::Bottom => "bottom",
        }
    }
    pub fn parse(s: &str) -> Option<Face> {
        Face::ALL.iter().copied().find(|f| f.name() == s)
    }
    /// The axis a face's outward normals point along (unit; `None` for `All` and `Side`).
    /// On imported meshes an axis face is a normal-direction rule: every surface whose
    /// outward normal lies within 45° of the axis (cos ≥ 0.7, the same cone the field
    /// crate's sweep mask and `region_facets` share) belongs to the face. Primitives keep
    /// their exact face semantics.
    pub fn axis(self) -> Option<[f64; 3]> {
        match self {
            Face::Px => Some([1.0, 0.0, 0.0]),
            Face::Nx => Some([-1.0, 0.0, 0.0]),
            Face::Py => Some([0.0, 1.0, 0.0]),
            Face::Ny => Some([0.0, -1.0, 0.0]),
            Face::Pz | Face::Top => Some([0.0, 0.0, 1.0]),
            Face::Nz | Face::Bottom => Some([0.0, 0.0, -1.0]),
            Face::All | Face::Side => None,
        }
    }
}

/// One face (or all faces) of one shape. Regions are unions of selectors.
/// `patch` selects a surface patch of an imported mesh (`mesh1.p3`) instead of a geometric
/// face; when present `shape` must name a mesh node and `face` is ignored.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Selector {
    pub shape: String,
    pub face: Face,
    /// Surface-patch id of the mesh node (segmentation ids start at 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch: Option<u32>,
}

/// A named portion of the part's surface, defined as a field (surface of a shape's face).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Region {
    pub id: String,
    pub selectors: Vec<Selector>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Support {
    pub id: String,
    pub region: String,
    /// Which displacement components are held at zero. `[true; 3]` = fully fixed.
    pub fixed: [bool; 3],
}

/// Default normal penalty foundation stiffness `k_n` (`MPa/mm`) when `k=` is omitted on `contact`.
pub const DEFAULT_CONTACT_K_MPA_MM: f64 = 10_000.0;

fn default_contact_k() -> f64 {
    DEFAULT_CONTACT_K_MPA_MM
}

/// Unilateral Signorini boundary contact (`u · n - gap ≤ 0, p_n ≥ 0, p_n (u · n - gap) = 0`)
/// against a rigid foundation or mating seat (`VISION.md §5.2 Pillar IV.2`).
///
/// - `normal`: optional explicit obstacle normal `(nx, ny, nz)` pointing from the part toward
///   the rigid obstacle (`u · n_hat > gap` = compression/penetration, `u · n_hat < gap` =
///   liftoff/separation with `p_n = 0`). When `None`, each boundary facet uses its outward
///   surface normal `n_f`.
/// - `k`: normal foundation stiffness `k_n > 0` in `MPa/mm` (`p_n = k_n max(0, u · n_hat - gap)`).
/// - `gap`: initial clearance `g_0 ≥ 0` in `mm` before contact engages (`0.0` = flush mating seat).
/// - `case`: optional case filter; empty string applies to every elastic/thermo-elastic case
///   (matching `supports`), while a non-empty string restricts the contact to that named case.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Contact {
    pub id: String,
    pub region: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal: Option<[f64; 3]>,
    #[serde(default = "default_contact_k")]
    pub k: f64,
    #[serde(default)]
    pub gap: f64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub case: String,
}

fn default_wedge_one() -> f64 {
    1.0
}

/// Closed-form Hertzian line or spherical-point bearing contact check
/// (`hertz <id> [mat=<id>] indenter=<id> r=<mm> [hole_r=<mm> | length=<mm>] force=<N> [wedge=<factor>]`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HertzContact {
    pub id: String,
    #[serde(default)]
    pub mat: String,
    pub indenter: String,
    pub r: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hole_r: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<f64>,
    pub force: f64,
    #[serde(default = "default_wedge_one")]
    pub wedge: f64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub case: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum LoadKind {
    /// Total force in N, distributed uniformly over the region's area.
    Force { vector: [f64; 3] },
    /// Pressure in MPa acting against the outward normal (positive pushes into the part).
    /// When `expr` (`pressure_fn="..."`) is present, evaluates the world-space field
    /// `p(x, y, z, r)` in MPa at surface Gauss points (`mpa` holds the scalar fallback /
    /// summary value).
    Pressure {
        mpa: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expr: Option<String>,
    },
    /// Axial bolt clamping preload in N applied over the region (inward normal clamping
    /// traction `newtons / area`, or an opposed `±newtons` clamping pinch along `axis`
    /// when `axis` is non-zero and facets span both sides of the region mid-plane).
    Preload {
        newtons: f64,
        #[serde(default, skip_serializing_if = "is_zero_vec3")]
        axis: [f64; 3],
    },
    /// Force per unit area (N/mm²) from a compiled `fn` over the region's face-local
    /// coordinates, applied in `dir`. `total` optionally rescales the function so the
    /// applied resultant equals that many newtons (signed against the stated direction).
    Distributed {
        expr: String,
        dir: LoadDir,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        total: Option<f64>,
    },
}

/// The direction a distributed load pushes in: a fixed global vector, or components
/// in the region's face-local frame (x, y, then the outward normal n).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "form", rename_all = "lowercase")]
pub enum LoadDir {
    Global { v: [f64; 3] },
    Local { v: [f64; 3] },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Load {
    pub id: String,
    pub region: String,
    /// Load case name. Loads sharing a case are applied together.
    pub case: String,
    pub kind: LoadKind,
}

/// A fixed boundary temperature (°C) on a labelled region for one thermal case, placed
/// the way a load is. Dirichlet in the conduction solve: every P2 node on the region's
/// facets takes the value; faces without a temperature are insulated (the natural
/// zero-flux condition). Two temperatures claiming the same region in one case cannot
/// both be carried by a shared node — `validate` refuses that pair.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Temperature {
    pub id: String,
    pub region: String,
    /// Fixed boundary temperature (°C), or reference/summary temperature when `expr` is set.
    pub celsius: f64,
    /// Optional world-space Dirichlet temperature field `T(x, y, z, r)` in °C (`temp_fn="..."`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expr: Option<String>,
    /// Thermal case name. Temperatures sharing a case are solved together, then drive
    /// thermal expansion from the solve's reference temperature.
    pub case: String,
}

/// A convective (Robin) boundary: the region's facets lose heat as `h·(T − t_inf)` per
/// unit area, `h` in W/(mm²·K) and the ambient/coolant temperature `t_inf` in °C. A
/// thermal case with no temperature region at all still solves when one convection with
/// `h > 0` is present: the band lifts the conduction matrix's constant mode and the body
/// settles to `t_inf`. A region may also carry a temperature in the same case — on shared
/// nodes the fixed value wins (its facets are driven, not convected).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Convection {
    pub id: String,
    pub region: String,
    /// Heat-transfer coefficient (W/(mm²·K)); 5 W/(m²·K) natural convection in air is
    /// 5e-6 in these units. Read against the solver's pinned solid conductivity
    /// k = 1 W/(mm·K) — the materials sheet carries no conductivity today.
    pub h: f64,
    /// Optional world-space convective film field `h(x, y, z, r)` in W/(mm²·K) (`h_fn="..."`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub h_expr: Option<String>,
    /// Ambient/coolant temperature (°C).
    pub t_inf: f64,
    /// Optional world-space ambient/coolant bulk temperature field `T_∞(x, y, z, r)` in °C (`tinf_fn="..."`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t_inf_expr: Option<String>,
    /// Thermal case name. A convection applies in the thermal case of the same name.
    pub case: String,
}

/// A prescribed surface heat flux (Neumann) boundary: the region's facets carry heat
/// flux `q` per unit area, positive into the solid, negative out. `q` in W/mm² (1 kW/m²
/// is 1e-3 here), read against the solver's pinned solid conductivity k = 1 W/(mm·K).
/// A flux band adds only to the right-hand side: it drives the field but does not fix
/// its level, so a case needs a temperature region or an `h > 0` convection as well.
/// Two flux statements on one region in one case superpose (their `q` adds), which is
/// legal by construction; a region may also carry a temperature or convection.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HeatFlux {
    pub id: String,
    pub region: String,
    /// Heat flux per unit area (W/mm²), positive into the solid.
    pub q: f64,
    /// Optional world-space Neumann surface heat flux `q(x, y, z, r)` in W/mm² (`q_fn="..."`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expr: Option<String>,
    /// Thermal case name. A heat flux applies in the thermal case of the same name.
    pub case: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Family {
    Gyroid,
    Primitive,
    Diamond,
}

impl Family {
    pub fn name(self) -> &'static str {
        match self {
            Family::Gyroid => "gyroid",
            Family::Primitive => "primitive",
            Family::Diamond => "diamond",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FillMode {
    /// Thin double-sided wall following the minimal surface.
    Sheet,
    /// Solid struts on one side of the minimal surface.
    Network,
}

/// Interior lattice fill.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Fill {
    pub family: Family,
    pub mode: FillMode,
    /// Unit cell edge length (mm) at low-stress (`rho_min`) regions.
    pub cell: f64,
    /// Optional minimum unit cell edge length (mm) at high-stress (`rho_max`) regions
    /// (`0 < cell_min <= cell`). When set with `cell_min < cell`, the local unit cell
    /// refines smoothly from `cell` (at `rho_min`) down to `cell_min` (at `rho_max`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell_min: Option<f64>,
    /// Optional secondary TPMS lattice family at high-stress (`rho_max`) regions; when
    /// set and distinct from `family`, the lattice morphs smoothly from `family` (at
    /// `rho_min`) to `morph` (at `rho_max`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub morph: Option<Family>,
    /// Solid skin thickness kept under the outer surface (mm).
    pub skin: f64,
    /// Optional peak skin thickness (mm) at high-stress regions; when `Some(sm)` with
    /// `sm > skin`, the outer shell thickens linearly with the local lattice grade from
    /// `skin` (at `rho_min`) to `skin_max` (at `rho_max`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skin_max: Option<f64>,
    /// Optional inward level-set boundary evolution depth (mm) in low-stress (`rho_min`)
    /// regions (`erode >= 0`). When set with `erode > 0`, the outer boundary evolves
    /// inward by `erode * (1 - t)` where `t ∈ [0, 1]` is the local normalized grade,
    /// while preserving full outer envelope along peak load paths (`t = 1`) and inside
    /// `protect` regions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub erode: Option<f64>,
    /// Relative density bounds of the lattice region (0..1).
    pub rho_min: f64,
    pub rho_max: f64,
    /// Grading exponent: ρ = ρmin + (ρmax − ρmin)·(σ/σref)^curve.
    pub curve: f64,
    /// Thinnest printable wall / strut (mm); densities are raised to respect it.
    pub min_wall: f64,
    /// Shapes kept solid within `margin` of their surface (e.g. holes).
    pub protect: Vec<String>,
    pub margin: f64,
    /// Load case that drives the grading; `None` uses the envelope over all cases.
    pub case: Option<String>,
    /// Euler X-Y-Z rotation (degrees) of the lattice frame relative to the part frame.
    #[serde(default, skip_serializing_if = "is_zero_vec3")]
    pub rotate: [f64; 3],
}

fn is_zero_vec3(v: &[f64; 3]) -> bool {
    *v == [0.0; 3]
}

impl Default for Fill {
    fn default() -> Self {
        Self {
            family: Family::Gyroid,
            mode: FillMode::Sheet,
            cell: 6.0,
            cell_min: None,
            morph: None,
            skin: 1.2,
            skin_max: None,
            erode: None,
            rho_min: 0.2,
            rho_max: 0.8,
            curve: 1.0,
            min_wall: 0.8,
            protect: Vec::new(),
            margin: 2.0,
            case: None,
            rotate: [0.0; 3],
        }
    }
}

/// Working fluid library for macroscopic Darcy–Forchheimer porous flow and TPMS conjugate HX.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HxFluid {
    /// Liquid water at ~300 K (`ρ = 997 kg/m³`, `μ = 8.9e-4 Pa·s`, `c_p = 4182 J/(kg·K)`, `k = 0.607 W/(m·K)`).
    #[default]
    Water,
    /// Dry air at 1 atm, 300 K (`ρ = 1.184 kg/m³`, `μ = 1.85e-5 Pa·s`, `c_p = 1006 J/(kg·K)`, `k = 0.0262 W/(m·K)`).
    Air,
    /// 50/50 water–ethylene glycol coolant (`ρ = 1065 kg/m³`, `μ = 2.8e-3 Pa·s`, `c_p = 3350 J/(kg·K)`, `k = 0.415 W/(m·K)`).
    Glycol50,
    /// Pressurized helium gas at 2 MPa, ~500 K (`ρ = 1.92 kg/m³`, `μ = 2.80e-5 Pa·s`, `c_p = 5193 J/(kg·K)`, `k = 0.220 W/(m·K)`).
    He2Mpa,
}

impl HxFluid {
    pub fn name(self) -> &'static str {
        match self {
            HxFluid::Water => "water",
            HxFluid::Air => "air",
            HxFluid::Glycol50 => "glycol50",
            HxFluid::He2Mpa => "he_2mpa",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "water" | "h2o" => Some(HxFluid::Water),
            "air" => Some(HxFluid::Air),
            "glycol50" | "glycol" | "egw50" => Some(HxFluid::Glycol50),
            "he_2mpa" | "helium" | "he" => Some(HxFluid::He2Mpa),
            _ => None,
        }
    }

    /// Thermophysical properties `(rho_kg_m3, mu_pa_s, cp_j_kg_k, k_w_m_k)`.
    pub fn properties(self) -> (f64, f64, f64, f64) {
        match self {
            HxFluid::Water => (997.0, 8.90e-4, 4182.0, 0.607),
            HxFluid::Air => (1.184, 1.85e-5, 1006.0, 0.0262),
            HxFluid::Glycol50 => (1065.0, 2.80e-3, 3350.0, 0.415),
            HxFluid::He2Mpa => (1.920, 2.80e-5, 5193.0, 0.220),
        }
    }
}

/// Flow arrangement for TPMS porous conjugate heat exchange (`ε–NTU`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HxArrangement {
    #[default]
    Counterflow,
    Parallel,
    Crossflow,
    /// Single-stream porous coldplate / regenerator exchanging heat with an isothermal core/wall at `cold_tin` (`C_r = 0`).
    IsothermalWall,
}

impl HxArrangement {
    pub fn name(self) -> &'static str {
        match self {
            HxArrangement::Counterflow => "counterflow",
            HxArrangement::Parallel => "parallel",
            HxArrangement::Crossflow => "crossflow",
            HxArrangement::IsothermalWall => "isothermal_wall",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "counterflow" | "counter" => Some(HxArrangement::Counterflow),
            "parallel" | "coflow" => Some(HxArrangement::Parallel),
            "crossflow" | "cross" => Some(HxArrangement::Crossflow),
            "isothermal_wall" | "isothermal" | "coldplate" => Some(HxArrangement::IsothermalWall),
            _ => None,
        }
    }
}

/// Macroscopic Darcy–Forchheimer porous flow and two-stream TPMS conjugate heat-exchanger spec.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HxSpec {
    /// Inlet port surface region id (`Γ_in`).
    pub inlet: String,
    /// Outlet port surface region id (`Γ_out`).
    pub outlet: String,
    /// Primary / hot stream mass flow rate `ṁ_hot` (kg/s).
    pub mdot: f64,
    /// Primary / hot stream inlet temperature `T_{hot,in}` (°C).
    #[serde(default = "default_hx_tin")]
    pub tin: f64,
    /// Primary / hot stream working fluid.
    #[serde(default)]
    pub fluid: HxFluid,
    /// Two-stream flow arrangement (`counterflow`, `parallel`, `crossflow`, `isothermal_wall`).
    #[serde(default)]
    pub arrangement: HxArrangement,
    /// Optional secondary / cold stream mass flow rate `ṁ_cold` (kg/s); `None` uses `mdot`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cold_mdot: Option<f64>,
    /// Secondary / cold stream inlet temperature (or isothermal wall temperature) `T_{cold,in}` (°C).
    #[serde(default = "default_hx_cold_tin")]
    pub cold_tin: f64,
    /// Optional secondary / cold stream working fluid; `None` uses `fluid`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cold_fluid: Option<HxFluid>,
    /// Reference outlet pressure `p_out` (kPa).
    #[serde(default = "default_hx_pout_kpa")]
    pub pout_kpa: f64,
}

fn default_hx_tin() -> f64 {
    80.0
}
fn default_hx_cold_tin() -> f64 {
    20.0
}
fn default_hx_pout_kpa() -> f64 {
    100.0
}

/// CNC machine digital-twin specification (`machine preset=… gcode="path"`). Carries a machine
/// plant (by preset id or inline JSON), a toolpath, and compensation parameters. The doc crate is a
/// leaf (cannot depend on fieldsmith-solve), so the plant/tool/cutting are JSON strings bridged to
/// `fieldsmith_solve::machine` types in core. See docs/design/cnc-machine-twin.md.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MachineSpec {
    /// Machine plant preset id resolved in core (e.g. `duet_home_made`).
    #[serde(default = "default_machine_preset")]
    pub preset: String,
    /// Inline `MachinePlant` JSON overriding the preset (arbitrary machine specs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plant_json: Option<String>,
    /// Toolpath G-code file path (read by the CLI / native host).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gcode_path: Option<String>,
    /// Inline toolpath G-code text (browser .fsm solve, no filesystem).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gcode_text: Option<String>,
    /// Inline `ToolModel` JSON (defaults to the workbench tool if absent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_json: Option<String>,
    /// Inline `Cutting` JSON (defaults to the workbench cutting params if absent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cutting_json: Option<String>,
    /// Inline `ThermalState` JSON for the thermal-drift compensation loop (simulated thermistors).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thermal_json: Option<String>,
    /// Compensation-model calibration uncertainty (residual is model-accuracy-limited).
    #[serde(default = "default_machine_error")]
    pub model_error_frac: f64,
    /// Compliance-map grid resolution (nx = ny).
    #[serde(default = "default_machine_map_n")]
    pub map_n: usize,
}
fn default_machine_preset() -> String {
    "duet_home_made".to_string()
}
fn default_machine_error() -> f64 {
    0.15
}
fn default_machine_map_n() -> usize {
    41
}

/// Coupled 1D SDF / graded-TPMS channel <-> 3D P2 thermo-elastic FEA specification (`channel ...`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChannelCouplingSpec {
    /// Surface region id receiving bound `Convection` / `Pressure` BCs and providing 3D `T_wall(s)` / `δ_n(s)`.
    pub region: String,
    /// March axis (`"x"`, `"y"`, `"z"`, or `"r"`).
    #[serde(default = "default_channel_axis")]
    pub axis: String,
    /// Passage extraction mode (`"auto"`, `"interior_void"`, `"solid_core"`, or `"porous_fill"`).
    #[serde(default = "default_channel_mode")]
    pub mode: String,
    /// Optional shape node id to slice instead of the full document body.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    /// Axial / radial station count (`4..=200`).
    #[serde(default = "default_channel_stations")]
    pub stations: usize,
    /// Optional `[s_start, s_end]` span in mm.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span: Option<[f64; 2]>,
    /// Optional transverse marching-squares spacing `h` in mm.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slice_h: Option<f64>,
    /// Mass flow rate `ṁ` in kg/s.
    #[serde(default = "default_channel_mdot")]
    pub mdot: f64,
    /// Fluid density `ρ` in kg/m³.
    #[serde(default = "default_channel_density")]
    pub density: f64,
    /// Dynamic viscosity `μ` in Pa·s.
    #[serde(default = "default_channel_viscosity")]
    pub viscosity: f64,
    /// Fluid thermal conductivity `k_f` in W/(m·K).
    #[serde(default = "default_channel_k")]
    pub conductivity: f64,
    /// Fluid specific heat `c_p` in J/(kg·K).
    #[serde(default = "default_channel_cp")]
    pub cp: f64,
    /// Wall sand-grain roughness `ε` in mm.
    #[serde(default = "default_channel_roughness")]
    pub roughness: f64,
    /// Inlet static pressure `p_in` in MPa.
    #[serde(default = "default_channel_pin")]
    pub pin: f64,
    /// Inlet bulk temperature `T_in` in °C.
    #[serde(default = "default_channel_tin")]
    pub tin: f64,
    /// Initial/reference wall temperature `T_wall^(0)` in °C.
    #[serde(default = "default_channel_twall")]
    pub twall: f64,
    /// Thermal case name for the bound Robin `Convection` BC.
    #[serde(default = "default_channel_thermal_case")]
    pub thermal_case: String,
    /// Optional mechanical case name for the bound static `Pressure` BC.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pressure_case: Option<String>,
    /// Iterate 3D P2 FEA `T_wall_3D(s)` <-> 1D channel march with Aitken Δ² relaxation until convergence.
    #[serde(default = "default_channel_fixed_point")]
    pub fixed_point: bool,
    /// Convergence tolerance `max_s |T_wall^(k+1)(s) - T_wall^(k)(s)|` in °C.
    #[serde(default = "default_channel_tol")]
    pub tol: f64,
    /// Maximum Picard/Aitken fixed-point iterations.
    #[serde(default = "default_channel_max_iters")]
    pub max_iters: usize,
    /// Feed solved 3D thermo-elastic / pressure normal displacement `δ_n(s)` back into passage clearance `A(s)`.
    #[serde(default)]
    pub compliance_feedback: bool,
}

fn default_channel_axis() -> String {
    "z".to_string()
}
fn default_channel_mode() -> String {
    "auto".to_string()
}
fn default_channel_stations() -> usize {
    24
}
fn default_channel_mdot() -> f64 {
    0.05
}
fn default_channel_density() -> f64 {
    997.0
}
fn default_channel_viscosity() -> f64 {
    8.9e-4
}
fn default_channel_k() -> f64 {
    0.60
}
fn default_channel_cp() -> f64 {
    4182.0
}
fn default_channel_roughness() -> f64 {
    0.005
}
fn default_channel_pin() -> f64 {
    0.50
}
fn default_channel_tin() -> f64 {
    20.0
}
fn default_channel_twall() -> f64 {
    120.0
}
fn default_channel_thermal_case() -> String {
    "Channel Thermal".to_string()
}
fn default_channel_fixed_point() -> bool {
    true
}
fn default_channel_tol() -> f64 {
    0.05
}
fn default_channel_max_iters() -> usize {
    12
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlasticityLaw {
    /// 3D Hencky–Ilyushin J2 secant elasto-plasticity with Hollomon power-law hardening.
    J2,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SolveSettings {
    /// Target element size for the finest analysis level (mm). `None` = automatic.
    pub size: Option<f64>,
    /// When set, an analysis also solves for this many modal (natural-frequency) modes.
    /// `None` = static solves only. The frequencies run on the same mesh as the statics
    /// (M8): one meshing serves both.
    pub modes: Option<usize>,
    /// Reference temperature (°C) the thermal strain measures from: ε_th = α·(T − t_ref).
    /// Thermal stress on a fully free part is zero exactly at the reference temperature.
    /// The statement's unit is °C like the temperature values. M14.
    #[serde(default)]
    pub t_ref: Option<f64>,
    /// Build orientation `(theta_deg, phi_deg)` in degrees (`theta` tilt from `+Z`, `phi`
    /// azimuth in XY from `+X` toward `+Y`). `None` defaults to `+Z` (`(0, 0)`). M24.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<[f64; 2]>,
    /// Optional nonlinear constitutive law for 3D static stress solves (`solve plasticity=j2`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plasticity: Option<PlasticityLaw>,
    /// Optional solver-level J2 Hollomon strain-hardening exponent override `n ∈ (0, 1]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hardening_n: Option<f64>,
    /// Optional transient conduction / thermal-shock horizon `t_end > 0` in seconds (`solve t_end=10`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t_end: Option<f64>,
    /// Optional uniform BDF2 transient step count `steps ∈ [1, 500]` (defaults to `20` when `t_end` is set).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps: Option<usize>,
    /// Optional initial body temperature `T(x, 0) = t_init` in `°C` (defaults to `t_ref.unwrap_or(20.0)`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t_init: Option<f64>,
}

impl Document {
    /// Find a node anywhere in the tree by id.
    /// Assign `mat` as the material label of the node `target` (searched recursively).
    /// False when the document declares no shape with that id.
    pub fn set_node_material(&mut self, target: &str, mat: &str) -> bool {
        fn rec(nodes: &mut [Node], target: &str, mat: &str) -> bool {
            for n in nodes {
                if n.id == target {
                    n.material = Some(mat.to_string());
                    return true;
                }
                if let NodeKind::Group { children, .. } = &mut n.kind {
                    if rec(children, target, mat) {
                        return true;
                    }
                }
            }
            false
        }
        rec(&mut self.root, target, mat)
    }

    /// Every non-suppressed node's material label, document order: `(node id, material)`.
    pub fn material_labels(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        Self::for_each_labelled(&self.root, &mut |n, m| {
            if !n.suppressed {
                out.push((n.id.clone(), m.to_string()));
            }
        });
        out
    }

    /// Multi-material assembly note for the solve and export: volumes carrying an
    /// explicit `material <id> on <node>` distinct from the base document material are
    /// evaluated with their assigned per-volume properties (E, CTE, density) and travel
    /// with the 3MF export.
    pub fn material_warnings(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mixed: Vec<String> = self
            .material_labels()
            .iter()
            .filter(|(_, m)| *m != self.material)
            .map(|(id, m)| format!("'{id}' ({m})"))
            .collect();
        if !mixed.is_empty() {
            out.push(format!(
                "Volumes {} carry a different material label; the solve evaluates each volume with its assigned material alongside base '{}' and exports labels to 3MF.",
                mixed.join(", "),
                self.material
            ));
        }
        out
    }

    /// Visit `(node, its material id)` for every labelled node, groups recursed, including
    /// suppressed ones (`validate` checks the label id even where the node is inactive).
    fn for_each_labelled<'a>(nodes: &'a [Node], f: &mut impl FnMut(&'a Node, &'a str)) {
        for n in nodes {
            if let Some(m) = &n.material {
                f(n, m);
            }
            if let NodeKind::Group { children, .. } = &n.kind {
                Self::for_each_labelled(children, f);
            }
        }
    }

    /// Assign `col` as the render colour of the node `target` (searched recursively);
    /// `None` clears it. False when the document declares no shape with that id.
    pub fn set_node_color(&mut self, target: &str, col: Option<String>) -> bool {
        fn rec(nodes: &mut [Node], target: &str, col: Option<&str>) -> bool {
            for n in nodes {
                if n.id == target {
                    n.color = col.map(|s| s.to_string());
                    return true;
                }
                if let NodeKind::Group { children, .. } = &mut n.kind {
                    if rec(children, target, col) {
                        return true;
                    }
                }
            }
            false
        }
        rec(&mut self.root, target, col.as_deref())
    }

    /// Visit `(node, its colour)` for every coloured node, groups recursed, including
    /// suppressed ones (`validate` checks the hex even where the node is inactive).
    fn for_each_coloured<'a>(nodes: &'a [Node], f: &mut impl FnMut(&'a Node, &'a str)) {
        for n in nodes {
            if let Some(c) = &n.color {
                f(n, c);
            }
            if let NodeKind::Group { children, .. } = &n.kind {
                Self::for_each_coloured(children, f);
            }
        }
    }

    pub fn find(&self, id: &str) -> Option<&Node> {
        fn rec<'a>(nodes: &'a [Node], id: &str) -> Option<&'a Node> {
            for n in nodes {
                if n.id == id {
                    return Some(n);
                }
                if let NodeKind::Group { children, .. } = &n.kind {
                    if let Some(f) = rec(children, id) {
                        return Some(f);
                    }
                }
            }
            None
        }
        rec(&self.root, id)
    }

    /// Mutable `find`: the parameter sweep (M16) edits one number of one node in place.
    pub fn find_mut(&mut self, id: &str) -> Option<&mut Node> {
        fn rec<'a>(nodes: &'a mut [Node], id: &str) -> Option<&'a mut Node> {
            for n in nodes {
                if n.id == id {
                    return Some(n);
                }
                if let NodeKind::Group { children, .. } = &mut n.kind {
                    if let Some(f) = rec(children, id) {
                        return Some(f);
                    }
                }
            }
            None
        }
        rec(&mut self.root, id)
    }

    /// All node ids in tree order.
    pub fn node_ids(&self) -> Vec<String> {
        fn rec(nodes: &[Node], out: &mut Vec<String>) {
            for n in nodes {
                out.push(n.id.clone());
                if let NodeKind::Group { children, .. } = &n.kind {
                    rec(children, out);
                }
            }
        }
        let mut out = Vec::new();
        rec(&self.root, &mut out);
        out
    }

    /// Load case names in first-appearance order.
    pub fn load_cases(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for l in &self.loads {
            if !out.contains(&l.case) {
                out.push(l.case.clone());
            }
        }
        out
    }

    /// Thermal case names in first-appearance order (M14). Parses give every temperature
    /// the default case "Thermal 1", so an unnamed thermal field is one case; convection
    /// bands join the same name space.
    pub fn thermal_cases(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for t in &self.temperatures {
            if !out.contains(&t.case) {
                out.push(t.case.clone());
            }
        }
        for c in &self.convections {
            if !out.contains(&c.case) {
                out.push(c.case.clone());
            }
        }
        for f in &self.heat_fluxes {
            if !out.contains(&f.case) {
                out.push(f.case.clone());
            }
        }
        out
    }

    /// Validate references and values. Returns human-readable problems (empty = valid).
    pub fn validate(&self) -> Vec<String> {
        let mut errs = Vec::new();
        let ids = self.node_ids();
        let mut seen = std::collections::HashSet::new();
        for id in &ids {
            if !crate::fsm::is_ident(id) {
                errs.push(format!(
                    "'{id}' is not a valid name (letters, digits, _; not starting with a digit)"
                ));
            }
            if !seen.insert(id.clone()) {
                errs.push(format!("Name '{id}' is used more than once"));
            }
        }
        // Lets share the name space with statement ids (the parser checks both
        // directions as statements are read; this is the backstop for json-built docs).
        for l in &self.lets {
            if !crate::fsm::is_ident(&l.name) {
                errs.push(format!(
                    "let '{}' is not a valid name (letters, digits, _; not starting with a digit)",
                    l.name
                ));
            }
            // Loads, supports and temperatures are in no `seen` set of their own at
            // this point, so check them directly.
            if !seen.insert(l.name.clone())
                || self.loads.iter().any(|x| x.id == l.name)
                || self.supports.iter().any(|x| x.id == l.name)
                || self.contacts.iter().any(|x| x.id == l.name)
                || self.hertz_contacts.iter().any(|x| x.id == l.name)
                || self.temperatures.iter().any(|x| x.id == l.name)
                || self.convections.iter().any(|x| x.id == l.name)
                || self.heat_fluxes.iter().any(|x| x.id == l.name)
            {
                errs.push(format!("Name '{}' is used more than once", l.name));
            }
        }
        // Consumers name existing statements, and their canonical expressions must
        // still evaluate against the lets — json surgery can leave both stale.
        let let_values: Vec<(String, f64)> = self
            .lets
            .iter()
            .map(|l| (l.name.clone(), l.value))
            .collect();
        for l in &self.lets {
            let spec = format!("let '{}'", l.name);
            match crate::fsm::eval_expr(&l.expr, &let_values) {
                Ok(v) if v.is_finite() => {}
                Ok(_) => errs.push(format!("The {spec} value is not finite")),
                Err(m) => errs.push(format!("The {spec} does not evaluate: {m}")),
            }
        }
        for c in &self.consumed {
            let named = ids.contains(&c.target)
                || self.loads.iter().any(|l| l.id == c.target)
                || self.contacts.iter().any(|ct| ct.id == c.target)
                || self.hertz_contacts.iter().any(|hc| hc.id == c.target)
                || self.custom_materials.iter().any(|m| m.id == c.target)
                || (c.target == "fill" && self.fill.is_some())
                || (c.target == "hx" && self.hx.is_some())
                || (c.target == "channel" && self.channel.is_some())
                || self.temperatures.iter().any(|t| t.id == c.target)
                || self.convections.iter().any(|v| v.id == c.target)
                || self.heat_fluxes.iter().any(|v| v.id == c.target);
            if !named {
                errs.push(format!(
                    "An expression consumer references '{}', which does not exist",
                    c.target
                ));
                continue;
            }
            let spec = match c.comp {
                Some(n) => format!("{}.{}.{}", c.target, c.attr, n),
                None => format!("{}.{}", c.target, c.attr),
            };
            match crate::fsm::eval_expr(&c.expr, &let_values) {
                Ok(v) if v.is_finite() => {}
                Ok(_) => errs.push(format!("The expression for '{spec}' value is not finite")),
                Err(m) => errs.push(format!(
                    "The expression for '{spec}' does not evaluate: {m}"
                )),
            }
        }
        let region_ids: Vec<&str> = self.regions.iter().map(|r| r.id.as_str()).collect();
        for r in &self.regions {
            if !seen.insert(r.id.clone()) {
                errs.push(format!("Name '{}' is used more than once", r.id));
            }
            if r.selectors.is_empty() {
                errs.push(format!("Region '{}' selects nothing", r.id));
            }
            for s in &r.selectors {
                if !ids.contains(&s.shape) {
                    errs.push(format!(
                        "Region '{}' refers to missing shape '{}'",
                        r.id, s.shape
                    ));
                }
                if let Some(p) = s.patch {
                    if p == 0 {
                        errs.push(format!(
                            "Region '{}' patch selector '{p}' is not a patch id (patches start at 1)",
                            r.id
                        ));
                    }
                    match self.find(&s.shape) {
                        None => {} // already reported as a missing shape
                        Some(n) => match &n.kind {
                            NodeKind::Mesh { patches, .. } => {
                                if p > *patches {
                                    errs.push(format!(
                                        "Region '{}' selects patch '{p}' of '{}' but the import segmented {patches} patches",
                                        r.id, s.shape
                                    ));
                                }
                            }
                            _ => {
                                errs.push(format!(
                                    "Region '{}' selects patch of '{}' which is not a mesh node",
                                    r.id, s.shape
                                ));
                            }
                        },
                    }
                }
                if s.face == Face::Side
                    && self
                        .find(&s.shape)
                        .is_some_and(|n| matches!(&n.kind, NodeKind::Mesh { .. }))
                {
                    errs.push(format!(
                        "Region '{}' faces 'side' of mesh '{}' — a mesh has no side face; use its patch selector or another face",
                        r.id, s.shape
                    ));
                }
                // An extend node exposes its swept surface's face (M7): the axis faces
                // label the skirt wall, but `all` and `side` are not faces of a derived
                // solid.
                if matches!(s.face, Face::All | Face::Side)
                    && s.patch.is_none()
                    && self
                        .find(&s.shape)
                        .is_some_and(|n| matches!(&n.kind, NodeKind::Extend { .. }))
                {
                    errs.push(format!(
                        "Region '{}' faces '{}' of extend '{}' — an extend exposes its swept face, not '{}'",
                        r.id,
                        s.face.name(),
                        s.shape,
                        s.face.name()
                    ));
                }
            }
        }
        for s in &self.supports {
            if !region_ids.contains(&s.region.as_str()) {
                errs.push(format!(
                    "Support '{}' refers to missing region '{}'",
                    s.id, s.region
                ));
            }
            if !s.fixed.iter().any(|&f| f) {
                errs.push(format!("Support '{}' holds no direction", s.id));
            }
        }
        let mut seen_contacts = std::collections::HashSet::new();
        for c in &self.contacts {
            if !crate::fsm::is_ident(&c.id) {
                errs.push(format!(
                    "Contact '{}' is not a valid name (letters, digits, _; not starting with a digit)",
                    c.id
                ));
            }
            if !seen_contacts.insert(c.id.clone()) {
                errs.push(format!("Contact '{}' is defined more than once", c.id));
            }
            if !region_ids.contains(&c.region.as_str()) {
                errs.push(format!(
                    "Contact '{}' refers to missing region '{}'",
                    c.id, c.region
                ));
            }
            if !(c.k.is_finite() && c.k > 0.0) {
                errs.push(format!(
                    "Contact '{}' k= must be a positive finite stiffness in MPa/mm (got {})",
                    c.id, c.k
                ));
            }
            if !(c.gap.is_finite() && c.gap >= 0.0) {
                errs.push(format!(
                    "Contact '{}' gap= must be a finite initial clearance ≥ 0 in mm (got {})",
                    c.id, c.gap
                ));
            }
            if let Some(n) = c.normal {
                if !n.iter().all(|x| x.is_finite()) {
                    errs.push(format!(
                        "Contact '{}' normal= has a non-finite component",
                        c.id
                    ));
                } else if (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]) <= 1e-24 {
                    errs.push(format!(
                        "Contact '{}' normal= cannot be the zero vector",
                        c.id
                    ));
                }
            }
        }
        for l in &self.loads {
            if !region_ids.contains(&l.region.as_str()) {
                errs.push(format!(
                    "Load '{}' refers to missing region '{}'",
                    l.id, l.region
                ));
            }
            if let LoadKind::Pressure { mpa, expr } = &l.kind {
                let what = format!("load '{}'", l.id);
                if !mpa.is_finite() {
                    errs.push(format!("{what}: pressure= is not a finite number"));
                }
                if let Some(src) = expr {
                    if src.contains(['\n', '\r']) {
                        errs.push(format!(
                            "{what}: pressure_fn must be one line (separate bands with ';')"
                        ));
                    }
                    match crate::spatial::SpatialFn::compile_with_lets(src, &let_values) {
                        Ok(f) => {
                            errs.extend(f.static_checks(&format!("{what} pressure_fn"), false))
                        }
                        Err(e) => errs.push(format!("{what}: pressure_fn: {e}")),
                    }
                }
            }
            if let LoadKind::Preload { newtons, axis } = &l.kind {
                let what = format!("load '{}'", l.id);
                if !newtons.is_finite() {
                    errs.push(format!("{what}: preload= is not a finite number"));
                } else if *newtons == 0.0 {
                    errs.push(format!(
                        "{what}: preload=0 makes the clamping load vanish; give the intended bolt preload in N"
                    ));
                }
                if !axis.iter().all(|c| c.is_finite()) {
                    errs.push(format!("{what}: axis has a non-finite component"));
                }
            }
            if let LoadKind::Distributed { expr, dir, total } = &l.kind {
                let what = format!("load '{}'", l.id);
                match crate::loaddist::LoadFn::compile_with_lets(expr, &let_values) {
                    Ok(f) => errs.extend(f.static_checks(&what)),
                    Err(e) => errs.push(format!("{what}: fn: {e}")),
                }
                let (v, form) = match dir {
                    LoadDir::Global { v } => (v, "dir"),
                    LoadDir::Local { v } => (v, "local"),
                };
                if !v.iter().all(|c| c.is_finite()) {
                    errs.push(format!("{what}: {form} has a non-finite component"));
                } else if v.iter().all(|c| *c == 0.0) {
                    errs.push(format!("{what}: {form} is the zero vector"));
                }
                if expr.contains(['\n', '\r']) {
                    errs.push(format!(
                        "{what}: fn must be one line (separate bands with ';')"
                    ));
                }
                match total {
                    Some(t) if *t == 0.0 => errs.push(format!(
                        "{what}: total=0 makes the load vanish; give the intended resultant in N"
                    )),
                    Some(t) if !t.is_finite() => {
                        errs.push(format!("{what}: total= is not a finite number"))
                    }
                    _ => {}
                }
            }
        }
        // Temperatures (M14), placed like loads: missing regions name the same way. A case
        // name claimed by both namespaces cannot be solved honestly — the mechanical run
        // would ignore the temperature and the thermal run the loads — so name the clash.
        for t in &self.temperatures {
            if !region_ids.contains(&t.region.as_str()) {
                errs.push(format!(
                    "Temperature '{}' refers to missing region '{}'",
                    t.id, t.region
                ));
            }
            if !t.celsius.is_finite() {
                errs.push(format!(
                    "Temperature '{}' value is not a finite number",
                    t.id
                ));
            }
            if let Some(src) = &t.expr {
                let what = format!("Temperature '{}' temp_fn", t.id);
                if src.contains(['\n', '\r']) {
                    errs.push(format!(
                        "{what}: must be one line (separate bands with ';')"
                    ));
                }
                match crate::spatial::SpatialFn::compile_with_lets(src, &let_values) {
                    Ok(f) => errs.extend(f.static_checks(&what, false)),
                    Err(e) => errs.push(format!("{what}: {e}")),
                }
            }
            for l in &self.loads {
                if l.case == t.case {
                    errs.push(format!(
                        "Case '{}' is claimed by load '{}' and temperature '{}' — mixed \
                         mechanical and thermal cases are not supported yet (give one of \
                         them another case name)",
                        t.case, l.id, t.id
                    ));
                }
            }
        }
        // Two temperatures on one region in one thermal case can only coexist when they
        // agree; differing values would fight over the same nodes. Conflicts the geometry
        // creates (two regions meeting at shared edge nodes) are named at solve time,
        // where the mesh is known.
        for (i, a) in self.temperatures.iter().enumerate() {
            for b in &self.temperatures[..i] {
                if a.case == b.case
                    && a.region == b.region
                    && (a.celsius != b.celsius || a.expr != b.expr)
                {
                    errs.push(format!(
                        "Temperatures '{}' and '{}' set conflicting values ({} °C and \
                         {} °C) on region '{}' in thermal case '{}' — one value per \
                         region per case",
                        a.id, b.id, a.celsius, b.celsius, a.region, a.case
                    ));
                }
            }
        }
        // Convections (Robin), placed like temperatures: the same case-clash naming, and
        // the same one-value-per-region freedom. A fixed temperature on a region wins
        // over a convection there (its lift runs last), which is legal — a hot wall
        // washed by coolant and a cooled wall with h on other faces are the common
        // forms — so no clash is named for that pair.
        for c in &self.convections {
            if !region_ids.contains(&c.region.as_str()) {
                errs.push(format!(
                    "Convection '{}' refers to missing region '{}'",
                    c.id, c.region
                ));
            }
            if !(c.h.is_finite() && c.h >= 0.0) {
                errs.push(format!(
                    "Convection '{}' h= must be a finite number ≥ 0 (got {})",
                    c.id, c.h
                ));
            }
            if let Some(src) = &c.h_expr {
                let what = format!("Convection '{}' h_fn", c.id);
                if src.contains(['\n', '\r']) {
                    errs.push(format!(
                        "{what}: must be one line (separate bands with ';')"
                    ));
                }
                match crate::spatial::SpatialFn::compile_with_lets(src, &let_values) {
                    Ok(f) => errs.extend(f.static_checks(&what, true)),
                    Err(e) => errs.push(format!("{what}: {e}")),
                }
            }
            if !c.t_inf.is_finite() {
                errs.push(format!(
                    "Convection '{}' tinf= is not a finite number",
                    c.id
                ));
            }
            if let Some(src) = &c.t_inf_expr {
                let what = format!("Convection '{}' tinf_fn", c.id);
                if src.contains(['\n', '\r']) {
                    errs.push(format!(
                        "{what}: must be one line (separate bands with ';')"
                    ));
                }
                match crate::spatial::SpatialFn::compile_with_lets(src, &let_values) {
                    Ok(f) => errs.extend(f.static_checks(&what, false)),
                    Err(e) => errs.push(format!("{what}: {e}")),
                }
            }
            for l in &self.loads {
                if l.case == c.case {
                    errs.push(format!(
                        "Case '{}' is claimed by load '{}' and convection '{}' — mixed \
                         mechanical and thermal cases are not supported yet (give one of \
                         them another case name)",
                        c.case, l.id, c.id
                    ));
                }
            }
        }
        // Heat fluxes (Neumann), placed like convections: the same case-clash naming,
        // and — no range beyond finiteness, the sign is the convention (positive into
        // the solid). Two flux statements on one region in one case superpose by
        // construction (their `q` adds into the same load vector), so no clash is named
        // for that pair.
        for f in &self.heat_fluxes {
            if !region_ids.contains(&f.region.as_str()) {
                errs.push(format!(
                    "Heat flux '{}' refers to missing region '{}'",
                    f.id, f.region
                ));
            }
            if !f.q.is_finite() {
                errs.push(format!("Heat flux '{}' q= is not a finite number", f.id));
            }
            if let Some(src) = &f.expr {
                let what = format!("Heat flux '{}' q_fn", f.id);
                if src.contains(['\n', '\r']) {
                    errs.push(format!(
                        "{what}: must be one line (separate bands with ';')"
                    ));
                }
                match crate::spatial::SpatialFn::compile_with_lets(src, &let_values) {
                    Ok(sf) => errs.extend(sf.static_checks(&what, false)),
                    Err(e) => errs.push(format!("{what}: {e}")),
                }
            }
            for l in &self.loads {
                if l.case == f.case {
                    errs.push(format!(
                        "Case '{}' is claimed by load '{}' and heat flux '{}' — mixed \
                         mechanical and thermal cases are not supported yet (give one of \
                         them another case name)",
                        f.case, l.id, f.id
                    ));
                }
            }
        }
        // Two convections on one region in one thermal case can only coexist when they
        // agree; differing values would double-assemble the surface term.
        for (i, a) in self.convections.iter().enumerate() {
            for b in &self.convections[..i] {
                if a.case == b.case
                    && a.region == b.region
                    && (a.h != b.h
                        || a.t_inf != b.t_inf
                        || a.h_expr != b.h_expr
                        || a.t_inf_expr != b.t_inf_expr)
                {
                    errs.push(format!(
                        "Convections '{}' and '{}' set conflicting values (h {} and {}) on \
                         region '{}' in thermal case '{}' — one value per region per case",
                        a.id, b.id, a.h, b.h, a.region, a.case
                    ));
                }
            }
        }
        if let Some(hx) = &self.hx {
            if !region_ids.contains(&hx.inlet.as_str()) {
                errs.push(format!("hx inlet refers to missing region '{}'", hx.inlet));
            }
            if !region_ids.contains(&hx.outlet.as_str()) {
                errs.push(format!(
                    "hx outlet refers to missing region '{}'",
                    hx.outlet
                ));
            }
            if hx.inlet == hx.outlet {
                errs.push(format!(
                    "hx inlet and outlet must name distinct surface regions (both are '{}')",
                    hx.inlet
                ));
            }
            if !(hx.mdot.is_finite() && hx.mdot > 0.0) {
                errs.push(format!(
                    "hx mdot= must be a positive finite mass flow rate in kg/s (got {})",
                    hx.mdot
                ));
            }
            if let Some(cm) = hx.cold_mdot {
                if !(cm.is_finite() && cm > 0.0) {
                    errs.push(format!(
                        "hx cold_mdot= must be a positive finite mass flow rate in kg/s (got {cm})"
                    ));
                }
            }
            if !hx.tin.is_finite() {
                errs.push("hx tin= must be a finite temperature in °C".into());
            }
            if !hx.cold_tin.is_finite() {
                errs.push("hx cold_tin= must be a finite temperature in °C".into());
            }
            if !hx.pout_kpa.is_finite() {
                errs.push("hx pout= must be a finite pressure in kPa".into());
            }
        }
        if let Some(ch) = &self.channel {
            if !region_ids.contains(&ch.region.as_str()) {
                errs.push(format!(
                    "channel region refers to missing region '{}'",
                    ch.region
                ));
            }
            if !matches!(ch.axis.to_ascii_lowercase().as_str(), "x" | "y" | "z" | "r") {
                errs.push(format!(
                    "channel axis '{}' is invalid (expected x, y, z, or r)",
                    ch.axis
                ));
            }
            let mode_lo = ch.mode.to_ascii_lowercase();
            if !matches!(
                mode_lo.as_str(),
                "auto"
                    | "void"
                    | "interior"
                    | "interior_void"
                    | "hole"
                    | "solid"
                    | "core"
                    | "solid_core"
                    | "porous"
                    | "porous_fill"
                    | "tpms"
                    | "fill"
            ) {
                errs.push(format!(
                    "channel mode '{}' is invalid (expected auto, interior_void, solid_core, or porous_fill)",
                    ch.mode
                ));
            }
            if matches!(mode_lo.as_str(), "porous" | "porous_fill" | "tpms" | "fill")
                && self.fill.is_none()
            {
                errs.push(
                    "channel mode=porous_fill requires a `fill` statement in the document".into(),
                );
            }
            if let Some(ref nid) = ch.node_id {
                if !ids.contains(nid) {
                    errs.push(format!("channel node refers to missing shape '{nid}'"));
                }
            }
            if let Some([a, b]) = ch.span {
                if !(a.is_finite() && b.is_finite() && b > a) {
                    errs.push("channel span=(s0, s1) must satisfy s1 > s0".into());
                }
            }
            if !(ch.mdot.is_finite() && ch.mdot >= 0.0) {
                errs.push("channel mdot= must be finite and >= 0".into());
            }
            if !(ch.density.is_finite() && ch.density > 0.0) {
                errs.push("channel density= must be finite and > 0".into());
            }
            if !(ch.viscosity.is_finite() && ch.viscosity > 0.0) {
                errs.push("channel viscosity= must be finite and > 0".into());
            }
            if !(ch.conductivity.is_finite() && ch.conductivity > 0.0) {
                errs.push("channel conductivity= must be finite and > 0".into());
            }
            if !(ch.cp.is_finite() && ch.cp > 0.0) {
                errs.push("channel cp= must be finite and > 0".into());
            }
            if !(ch.tol.is_finite() && ch.tol > 0.0) {
                errs.push("channel tol= must be finite and > 0".into());
            }
            if ch.max_iters == 0 || ch.max_iters > 200 {
                errs.push("channel max_iters= must satisfy 1 <= max_iters <= 200".into());
            }
            if let Some(ref pcase) = ch.pressure_case {
                if pcase == &ch.thermal_case {
                    errs.push(format!(
                        "channel thermal_case and pressure_case cannot share case name '{}'",
                        ch.thermal_case
                    ));
                }
            }
        }
        if let Some(t) = self.solve.t_ref {
            if !t.is_finite() {
                errs.push("solve tref= is not a finite number".into());
            }
        }
        if let Some([th, ph]) = self.solve.build {
            if !th.is_finite() || !ph.is_finite() {
                errs.push("solve build= angles must be finite numbers".into());
            }
        }
        if let Some(hn) = self.solve.hardening_n {
            if !(hn.is_finite() && hn > 0.0 && hn <= 1.0) {
                errs.push("solve hardening_n= must satisfy 0 < hardening_n <= 1".into());
            }
        }
        if let Some(te) = self.solve.t_end {
            if !(te.is_finite() && te > 0.0) {
                errs.push("solve t_end= must be a positive finite time in seconds".into());
            }
        }
        if let Some(st) = self.solve.steps {
            if !(1..=500).contains(&st) {
                errs.push("solve steps= must satisfy 1 <= steps <= 500".into());
            }
        }
        if let Some(ti) = self.solve.t_init {
            if !ti.is_finite() {
                errs.push("solve t_init= must be a finite temperature in °C".into());
            }
        }
        if let Some(cs) = &self.coupled_system {
            if !crate::fsm::is_ident(cs) {
                errs.push(format!("coupled system '{cs}' is not a valid identifier"));
            }
        }
        for a in &self.asserts {
            if a.label.trim().is_empty() || a.metric.trim().is_empty() || a.target.trim().is_empty()
            {
                errs.push(format!(
                    "assert '{}' must state non-empty label, metric, and target",
                    a.label
                ));
            }
        }
        let mut seen_sketches = std::collections::HashSet::new();
        for sk in &self.sketches {
            if !crate::fsm::is_ident(&sk.id) {
                errs.push(format!(
                    "Sketch '{}' is not a valid name (letters, digits, _; not starting with a digit)",
                    sk.id
                ));
            }
            if !seen_sketches.insert(sk.id.clone()) {
                errs.push(format!("Sketch '{}' is defined more than once", sk.id));
            }
            if let crate::sketch::SketchPlane::OnFace { host_id, .. } = &sk.plane {
                if !ids.contains(host_id) {
                    errs.push(format!(
                        "Sketch '{}' refers to missing host shape '{}'",
                        sk.id, host_id
                    ));
                }
            }
            let mut sk_copy = sk.clone();
            match crate::sketch::solve_sketch(&mut sk_copy, &let_values) {
                Ok(rep) => {
                    if rep.status == crate::sketch::SketchStatus::OverConstrainedConflict {
                        errs.push(format!(
                            "Sketch '{}' has conflicting constraints: {}",
                            sk.id,
                            rep.conflicting_constraints.join(", ")
                        ));
                    }
                }
                Err(e) => errs.push(format!("Sketch '{}': {e}", sk.id)),
            }
        }
        let mut seen_sketch_feats = std::collections::HashSet::new();
        for b in &self.sketch_features {
            if !seen_sketch_feats.insert(b.feature_id.clone()) {
                errs.push(format!(
                    "Sketch feature '{}' is bound more than once",
                    b.feature_id
                ));
            }
            if !self.sketches.iter().any(|s| s.id == b.sketch_id) {
                errs.push(format!(
                    "Sketch feature '{}' refers to missing sketch '{}'",
                    b.feature_id, b.sketch_id
                ));
            }
            if !ids.contains(&b.feature_id) {
                errs.push(format!(
                    "Sketch feature '{}' refers to missing shape '{}'",
                    b.feature_id, b.feature_id
                ));
            }
        }
        for m in &self.custom_materials {
            if let Some(k) = m.k {
                if !(k.is_finite() && k > 0.0) {
                    errs.push(format!(
                        "Custom material '{}' k must be a positive finite number",
                        m.id
                    ));
                }
            }
            if let Some(cp) = m.cp {
                if !(cp.is_finite() && cp > 0.0) {
                    errs.push(format!(
                        "Custom material '{}' cp must be a positive finite number",
                        m.id
                    ));
                }
            }
            if let Some(yz) = m.yield_z {
                if !(yz.is_finite() && yz > 0.0) {
                    errs.push(format!(
                        "Custom material '{}' yield_z must be a positive finite number",
                        m.id
                    ));
                }
            }
            if let Some(sz) = m.shear_z {
                if !(sz.is_finite() && sz > 0.0) {
                    errs.push(format!(
                        "Custom material '{}' shear_z must be a positive finite number",
                        m.id
                    ));
                }
            }
            if let Some(hn) = m.hardening_n {
                if !(hn.is_finite() && hn > 0.0 && hn <= 1.0) {
                    errs.push(format!(
                        "Custom material '{}' hardening_n must satisfy 0 < hardening_n <= 1",
                        m.id
                    ));
                }
            }
            if let Some(hk) = m.hardening_k {
                if !(hk.is_finite() && hk > 0.0) {
                    errs.push(format!(
                        "Custom material '{}' hardening_k must be a positive finite number",
                        m.id
                    ));
                }
            }
            if let Some(wm) = m.weibull_m {
                if !(wm.is_finite() && wm > 0.0) {
                    errs.push(format!(
                        "Custom material '{}' weibull_m must be a positive finite number",
                        m.id
                    ));
                }
            }
        }
        // The thermal flow refuses a structural material with no sourced expansion coefficient
        // rather than solving with an assumed one — convection bands and heat fluxes
        // drive the same expansion recovery, so they open the gate too.
        if !self.temperatures.is_empty()
            || !self.convections.is_empty()
            || !self.heat_fluxes.is_empty()
        {
            if let Some(m) = crate::materials::find(self, &self.material) {
                if m.role.is_structural() && m.alpha.is_none() {
                    errs.push(format!(
                        "The thermal flow needs a thermal-expansion coefficient and material \
                         '{}' states none — pick a material whose sheet states a CTE, or \
                         give a custom material an a= value",
                        self.material
                    ));
                }
            }
            Self::for_each_labelled(&self.root, &mut |n, mid| {
                if !n.suppressed {
                    if let Some(m) = crate::materials::find(self, mid) {
                        if m.role.is_structural() && m.alpha.is_none() {
                            errs.push(format!(
                                "The thermal flow needs a thermal-expansion coefficient and material \
                                 '{mid}' on '{}' states none — pick a material whose sheet states a CTE, or \
                                 give a custom material an a= value",
                                n.id
                            ));
                        }
                    }
                }
            });
        }
        if crate::materials::find(self, &self.material).is_none() {
            errs.push(format!("Unknown material '{}'", self.material));
        }
        // Per-node labels name a material the document knows; the missing-target case is
        // a parse error (`fsm::parse` resolves `material <id> on <shape>` at parse end),
        // so only unchecked ids remain. Mixed labels are a warning, not an error — see
        // `material_warnings`.
        Self::for_each_labelled(&self.root, &mut |n, m| {
            if crate::materials::find(self, m).is_none() {
                errs.push(format!("Unknown material '{}' on '{}'", m, n.id));
            }
        });
        for hc in &self.hertz_contacts {
            if !hc.mat.is_empty()
                && hc.mat != "part"
                && crate::materials::find(self, &hc.mat).is_none()
            {
                errs.push(format!(
                    "Unknown material '{}' on hertz '{}'",
                    hc.mat, hc.id
                ));
            }
            if crate::materials::find(self, &hc.indenter).is_none() {
                errs.push(format!(
                    "Unknown indenter material '{}' on hertz '{}'",
                    hc.indenter, hc.id
                ));
            }
            if !hc.r.is_finite() || hc.r <= 0.0 {
                errs.push(format!("Hertz '{}' radius r must be positive", hc.id));
            }
            if let Some(hr) = hc.hole_r {
                if !hr.is_finite() || hr <= 0.0 {
                    errs.push(format!("Hertz '{}' hole_r must be positive", hc.id));
                }
            }
            if let Some(len) = hc.length {
                if !len.is_finite() || len <= 0.0 {
                    errs.push(format!("Hertz '{}' length must be positive", hc.id));
                }
            }
            if !hc.force.is_finite() || hc.force < 0.0 {
                errs.push(format!("Hertz '{}' force must be non-negative", hc.id));
            }
            if !hc.wedge.is_finite() || hc.wedge <= 0.0 {
                errs.push(format!("Hertz '{}' wedge must be positive", hc.id));
            }
        }
        // Colours travel to the 3MF writer as `displaycolor` (`#` + 6 or 8 hex digits);
        // a malformed value cannot render in the viewport either, so name it here.
        Self::for_each_coloured(&self.root, &mut |n, c| {
            if canonical_color(c).is_none() {
                errs.push(format!(
                    "Colour '{c}' on '{}' is not a hex colour ('#' plus 6 or 8 hex digits, e.g. '#21BB4C')",
                    n.id
                ));
            }
        });
        if let Some(f) = &self.fill {
            if f.cell <= 0.0 {
                errs.push("Fill cell size must be positive".into());
            }
            if let Some(cm) = f.cell_min {
                if !cm.is_finite() || cm <= 0.0 || cm > f.cell {
                    errs.push("Fill cell_min must satisfy 0 < cell_min <= cell".into());
                }
            }
            if let Some(sm) = f.skin_max {
                if !sm.is_finite() || sm < f.skin {
                    errs.push("Fill skin_max must be at least skin".into());
                }
            }
            if let Some(er) = f.erode {
                if !er.is_finite() || er < 0.0 {
                    errs.push("Fill erode must be non-negative".into());
                }
            }
            if !(0.0 < f.rho_min && f.rho_min <= f.rho_max && f.rho_max <= 1.0) {
                errs.push("Fill densities must satisfy 0 < ρmin ≤ ρmax ≤ 1".into());
            }
            for p in &f.protect {
                if !ids.contains(p) {
                    errs.push(format!("Fill protects missing shape '{p}'"));
                }
            }
        }
        // Extends reference a region that must name at least one mesh patch or mesh face;
        // direction, length and the per-parent derived-grid budget are checked against the
        // regions and mesh nodes themselves.
        Self::check_extends(self, &mut errs);
        // Shell/offset modifiers on mesh operands bake a derived grid when the operand is a
        // single hydrated mesh (M7); the eval-time wrap they fall back to is only sound
        // within the ±3·voxel band of the clamped voxel field. Name the fallback conditions
        // so the user sees why a modifier is not exact before anything solves.
        Self::check_mesh_modifiers(&self.root, &mut errs);
        let mut meshes = 0usize;
        Self::check_meshes(&self.root, &mut meshes, &mut errs);
        // The preview binds a leaf's distance grid and (when it has patches) its patch grid
        // as sampler3D textures; WebGL2 guarantees 16 sampler units per fragment shader, so
        // eight leaf textures exhaust that guarantee. The solve is not limited by this
        // count, only the preview is — but a document that previews wrong is still refused
        // at validate time. Multi-object 3MF imports make this many leaves routinely (V12).
        if meshes > 8 {
            errs.push(format!(
                "{meshes} mesh nodes in this document; at most 8 are previewable (up to two \
                 sampler3D textures per node against WebGL2's 16-sampler fragment guarantee)"
            ));
        }
        if let Some(sys) = &self.system_block {
            errs.extend(sys.validate(self));
        }
        for u in &self.uncertainties {
            let p = u.param.trim();
            if p.is_empty() {
                errs.push("Uncertainty parameter address cannot be empty".into());
            } else if let Err(msg) = crate::param::ParamAddr::parse(p) {
                errs.push(format!("Uncertainty '{}': {msg}", u.label));
            }
            if let Some(s) = u.std {
                if !s.is_finite() || s < 0.0 {
                    errs.push(format!(
                        "Uncertainty '{}' on '{}': std must be finite and >= 0",
                        u.label, u.param
                    ));
                }
            }
            if let Some(c) = u.cv {
                if !c.is_finite() || c < 0.0 {
                    errs.push(format!(
                        "Uncertainty '{}' on '{}': cv must be finite and >= 0",
                        u.label, u.param
                    ));
                }
            }
            let pos_std = u.std.is_some_and(|s| s.is_finite() && s > 0.0);
            let pos_cv = u.cv.is_some_and(|c| c.is_finite() && c > 0.0);
            if !pos_std && !pos_cv {
                errs.push(format!(
                    "Uncertainty '{}' on '{}': specify std > 0 or cv > 0",
                    u.label, u.param
                ));
            }
        }
        for obs in &self.observations {
            if obs.metric.trim().is_empty() {
                errs.push(format!(
                    "Observation '{}': metric cannot be empty",
                    obs.label
                ));
            }
            if !obs.measured.is_finite() {
                errs.push(format!(
                    "Observation '{}' on '{}': measured value must be finite",
                    obs.label, obs.metric
                ));
            }
            if !obs.std.is_finite() || obs.std <= 0.0 {
                errs.push(format!(
                    "Observation '{}' on '{}': std must be finite and > 0",
                    obs.label, obs.metric
                ));
            }
        }
        errs
    }

    /// Recursively validate shell/offset modifiers against their group's operands (M7,
    /// step 2): a mesh operand bakes exactly only when the group holds a single
    /// non-suppressed child and that child is a hydrated mesh; the parameter must be usable
    /// and fit the derived-grid budget. Everything else keeps the eval-time wrap, whose
    /// distance values are only exact within ±3·voxel of the surface.
    fn check_mesh_modifiers(root: &[Node], errs: &mut Vec<String>) {
        fn rec(nodes: &[Node], errs: &mut Vec<String>) {
            for n in nodes {
                if let NodeKind::Group {
                    children,
                    modifiers,
                } = &n.kind
                {
                    let mesh_kids: Vec<&Node> = children
                        .iter()
                        .filter(|c| matches!(&c.kind, NodeKind::Mesh { .. }))
                        .collect();
                    let live = children.iter().filter(|c| !c.suppressed).count();
                    for m in modifiers {
                        match m {
                            Modifier::Shell { thickness, .. } => {
                                Document::check_mesh_modifier(
                                    &n.id, "shell", *thickness, &mesh_kids, live, errs,
                                );
                            }
                            Modifier::Offset { distance } => {
                                Document::check_mesh_modifier(
                                    &n.id, "offset", *distance, &mesh_kids, live, errs,
                                );
                            }
                            _ => {}
                        }
                    }
                    rec(children, errs);
                }
            }
        }
        rec(root, errs);
    }

    /// One shell/offset modifier against its group's mesh operands. `param` is the shell
    /// thickness or the offset distance; a mesh child bakes only when it is the group's
    /// single live child, its grid is hydrated, and the parameter is usable and within the
    /// derived-grid budget — anything else keeps the eval-time wrap, which is named here.
    fn check_mesh_modifier(
        group: &str,
        what: &str,
        param: f64,
        mesh_kids: &[&Node],
        live: usize,
        errs: &mut Vec<String>,
    ) {
        if mesh_kids.is_empty() {
            return; // a purely analytic group: the wrap is exact, nothing to name
        }
        if live > 1 {
            errs.push(format!(
                "Group '{group}' {what}s {live} shapes: a shell/offset over several operands keeps the eval-time form, whose distances are exact only within ±3·voxel of each surface"
            ));
            return;
        }
        let Some(mesh) = mesh_kids.first() else {
            return;
        };
        let NodeKind::Mesh {
            hash, voxel, bbox, ..
        } = &mesh.kind
        else {
            return;
        };
        if !param.is_finite() || param == 0.0 {
            errs.push(format!(
                "Group '{group}' {what} parameter {param} is not usable (zero or not finite)"
            ));
            return;
        }
        if !voxel.is_finite() || *voxel <= 0.0 || bbox.iter().any(|v| !v.is_finite()) {
            return; // the mesh's own field checks report these
        }
        // Mirror the field crate's budget estimate (same span math as the extend budget,
        // with the modifier's extent in place of the sweep length): a bake whose expanded
        // grid would exceed the cell budget is refused at compile and keeps the wrap.
        const MAX_DERIVED_CELLS: f64 = 6_000_000.0;
        const MAX_DERIVED_SPACING: f64 = 8.0;
        let extent = param.abs();
        let mut s = voxel.max(1e-9);
        let cells = loop {
            let margin = (extent / s).ceil() * s + 3.0 * s;
            let c: f64 = (0..3)
                .map(|a| ((bbox[a + 3] - bbox[a] + 2.0 * margin) / s).ceil() + 1.0)
                .fold(1.0, |a: f64, b: f64| a * b);
            if c <= MAX_DERIVED_CELLS || s >= MAX_DERIVED_SPACING {
                break c;
            }
            s = (s * 2.0).min(MAX_DERIVED_SPACING);
        };
        if cells > MAX_DERIVED_CELLS {
            errs.push(format!(
                "Group '{group}' {what} of {param} mm on mesh '{hash}' would need about {:.0} grid cells (budget {}); raise the mesh's voxel spacing or lower the {what}",
                cells,
                MAX_DERIVED_CELLS as u64
            ));
        }
    }

    /// Recursively validate extend nodes: each names a region with at least one mesh-patch
    /// selector, a finite non-zero direction, a positive length, and parent meshes whose
    /// derived sweep grid fits the cell budget.
    fn check_extends(doc: &Document, errs: &mut Vec<String>) {
        fn rec(doc: &Document, nodes: &[Node], errs: &mut Vec<String>) {
            for n in nodes {
                if let NodeKind::Extend { region, dir, len } = &n.kind {
                    match doc.regions.iter().find(|r| r.id == *region) {
                        None => {
                            errs.push(format!(
                                "Extend '{}' refers to missing region '{}'",
                                n.id, region
                            ));
                        }
                        Some(r) => {
                            let parents: std::collections::HashSet<&str> = r
                                .selectors
                                .iter()
                                .filter(|s| {
                                    if s.patch.is_some() {
                                        return true;
                                    }
                                    // Face-direction selectors sweep too — but only from a
                                    // mesh node (patch ids for primitives are meaningless and
                                    // the compile requires a hydrated grid to sweep from).
                                    s.patch.is_none()
                                        && s.face.axis().is_some()
                                        && doc.find(&s.shape).is_some_and(|n| {
                                            matches!(&n.kind, NodeKind::Mesh { .. })
                                        })
                                })
                                .map(|s| s.shape.as_str())
                                .collect();
                            if parents.is_empty() {
                                errs.push(format!(
                                    "Extend '{}' region '{}' names no mesh patch or face to sweep",
                                    n.id, region
                                ));
                            }
                            for pid in &parents {
                                if let Some(pn) = doc.find(pid) {
                                    if let NodeKind::Mesh { voxel, bbox, .. } = &pn.kind {
                                        Document::check_extend_budget(
                                            &n.id, pid, *voxel, bbox, dir, *len, errs,
                                        );
                                    }
                                }
                            }
                        }
                    }
                    if dir.iter().all(|v| v.is_finite()) {
                        if dir.iter().all(|v| *v == 0.0) {
                            errs.push(format!("Extend '{}' has no direction (dir is zero)", n.id));
                        }
                    } else {
                        errs.push(format!("Extend '{}' direction is not finite", n.id));
                    }
                    if !len.is_finite() || *len <= 0.0 {
                        errs.push(format!("Extend '{}' length must be positive", n.id));
                    }
                }
                if let NodeKind::Group { children, .. } = &n.kind {
                    rec(doc, children, errs);
                }
            }
        }
        rec(doc, &doc.root, errs);
    }

    /// Upper-bound estimate of one parent's derived sweep grid. The builder spans the
    /// swept hull plus a three-cell skirt per side at the baked spacing; the hull lies
    /// inside the mesh's bounds and a node's grid spacing is never smaller than its
    /// voxel, so the same span at the voxel with no rounding is an upper bound. Trips
    /// before the preview waits on meshing work; the field crate's builder re-checks
    /// with the real spacing for paths that skip validate (same budget, mirrored here
    /// because the doc crate does not depend on the field crate).
    fn check_extend_budget(
        id: &str,
        parent: &str,
        voxel: f64,
        bbox: &[f64; 6],
        dir: &[f64; 3],
        len: f64,
        errs: &mut Vec<String>,
    ) {
        // A parent whose voxel or bounds are being reported separately is skipped here.
        if !voxel.is_finite() || voxel <= 0.0 || bbox.iter().any(|v| !v.is_finite()) {
            return;
        }
        let n = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
        if !n.is_finite() || n <= 0.0 || !len.is_finite() || len <= 0.0 {
            return;
        }
        const MAX_SWEEP_CELLS: f64 = 6_000_000.0;
        let cells: f64 = (0..3)
            .map(|a| {
                let dn = dir[a] / n;
                (bbox[a + 3] - bbox[a] + dn.abs() * len + 6.0 * voxel) / voxel + 1.0
            })
            .fold(1.0, |a: f64, b: f64| a * b);
        if cells.is_finite() && cells > MAX_SWEEP_CELLS {
            errs.push(format!(
                "Extend '{}' sweeps mesh '{}' into about {:.0} voxel cells (budget {}, raise the mesh's voxel spacing or shorten the extension)",
                id,
                parent,
                cells,
                MAX_SWEEP_CELLS as u64
            ));
        }
    }

    /// Recursively validate mesh-node field values and count them.
    fn check_meshes(nodes: &[Node], meshes: &mut usize, errs: &mut Vec<String>) {
        for n in nodes {
            if let NodeKind::Mesh {
                hash,
                units,
                up,
                voxel,
                bbox,
                ..
            } = &n.kind
            {
                *meshes += 1;
                let hex_ok = hash.len() == 16
                    && hash
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
                if !hex_ok {
                    errs.push(format!(
                        "Mesh '{}' hash '{hash}' is not a 16-digit hex fingerprint",
                        n.id
                    ));
                }
                if !matches!(units.as_str(), "mm" | "cm" | "m" | "in") {
                    errs.push(format!(
                        "Mesh '{}' units '{units}' is not one of mm, cm, m, in",
                        n.id
                    ));
                }
                if !matches!(up.as_str(), "y" | "z") {
                    errs.push(format!("Mesh '{}' up-axis '{up}' is not y or z", n.id));
                }
                if !voxel.is_finite() || *voxel <= 0.0 {
                    errs.push(format!("Mesh '{}' voxel size must be positive", n.id));
                }
                if bbox.iter().any(|v| !v.is_finite()) {
                    errs.push(format!("Mesh '{}' bounds are not finite", n.id));
                } else if bbox[0] > bbox[3] || bbox[1] > bbox[4] || bbox[2] > bbox[5] {
                    errs.push(format!("Mesh '{}' bounds are inverted", n.id));
                }
            }
            if let NodeKind::Group { children, .. } = &n.kind {
                Self::check_meshes(children, meshes, errs);
            }
        }
    }

    /// A fresh unique id with the given prefix (`box1`, `box2`, …). Lets share the
    /// name space, so their names are taken too.
    pub fn fresh_id(&self, prefix: &str) -> String {
        let mut taken: std::collections::HashSet<String> = self.node_ids().into_iter().collect();
        taken.extend(self.regions.iter().map(|r| r.id.clone()));
        taken.extend(self.supports.iter().map(|r| r.id.clone()));
        taken.extend(self.contacts.iter().map(|r| r.id.clone()));
        taken.extend(self.hertz_contacts.iter().map(|r| r.id.clone()));
        taken.extend(self.loads.iter().map(|r| r.id.clone()));
        taken.extend(self.temperatures.iter().map(|r| r.id.clone()));
        taken.extend(self.lets.iter().map(|l| l.name.clone()));
        (1..)
            .map(|i| format!("{prefix}{i}"))
            .find(|c| !taken.contains(c))
            .unwrap()
    }
}
