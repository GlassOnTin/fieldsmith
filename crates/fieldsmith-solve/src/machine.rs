//! Reusable CNC machine digital-twin model + deflection pre-compensation post-processor.
//!
//! Abstracts the V80 machine structural model (Q16) and the Q17 compensation proof into a general
//! feature: ANY machine spec (beam sections + materials + rails/screws/spindle) loads as a
//! [`MachinePlant`], yielding a position-dependent tool-point compliance map + estimated modes;
//! ANY toolpath + tool model runs through [`compensate`] to predict deflection, emit pre-compensated
//! G-code, and report the residual. This is the engine behind the Machine Twin workbench + deep links
//! (docs/design/cnc-machine-twin.md). Reduced-order beam-section model (a full continuum FEM of long
//! thin-wall beams is infeasible under the memory cap); joints are lumped compliance in series.
//!
//! Model-accuracy-limited: the compliance uses assumed material/joint parameters (epoxy-granite
//! modulus, rail contact stiffness) until measured (Tier 4). The compensation residual is reported
//! against a configurable calibration uncertainty so the UI can show the realistic residual floor.

use serde::{Deserialize, Serialize};

/// A beam cross-section (the structural members of the machine).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Section {
    /// Solid rectangular box w×h (mm).
    SolidBox { w: f64, h: f64 },
    /// Hollow box (e.g. T-slot extrusion approximated as outer/inner rectangle).
    HollowBox { outer: [f64; 2], inner: [f64; 2] },
    /// Composite box: outer box wall of `wall_e` material + core fill of `fill_e` (e.g. steel box
    /// filled with epoxy granite). Transformed-section EI = E_wall·I_wall + E_fill·I_core.
    CompositeBox {
        outer: [f64; 2],
        wall: f64,
        wall_e: f64,
        fill_e: f64,
        fill_rho: f64,
    },
}

impl Section {
    /// Strong-axis bending stiffness EI (N·mm²) and area (mm²) and mass/length (kg/m).
    pub fn ei_area_mass(&self, e: f64, rho: f64) -> (f64, f64, f64) {
        match self {
            Section::SolidBox { w, h } => {
                let i = w * h.powi(3) / 12.0;
                let a = w * h;
                (e * i, a, a * rho * 1e-3)
            }
            Section::HollowBox { outer, inner } => {
                let i = (outer[0] * outer[1].powi(3) - inner[0] * inner[1].powi(3)) / 12.0;
                let a = outer[0] * outer[1] - inner[0] * inner[1];
                (e * i, a, a * rho * 1e-3)
            }
            Section::CompositeBox {
                outer,
                wall,
                wall_e,
                fill_e,
                fill_rho,
            } => {
                let i_outer = outer[0] * outer[1].powi(3) / 12.0;
                let wi = outer[0] - 2.0 * wall;
                let hi = outer[1] - 2.0 * wall;
                let i_inner = wi * hi.powi(3) / 12.0;
                let ei = wall_e * (i_outer - i_inner) + fill_e * i_inner;
                let a_wall = outer[0] * outer[1] - wi * hi;
                let a_fill = wi * hi;
                let mass = (a_wall * rho + a_fill * fill_rho) * 1e-3;
                (ei, a_wall + a_fill, mass)
            }
        }
    }

    /// Weak-axis bending stiffness EI (N·mm²) — bending about the axis that makes the *width* the
    /// depth (lateral bending), the complement of [`ei_area_mass`]'s strong axis. Used for the X/Y
    /// directional compliance maps.
    pub fn ei_weak(&self, e: f64) -> f64 {
        match self {
            Section::SolidBox { w, h } => e * (h * w.powi(3) / 12.0),
            Section::HollowBox { outer, inner } => {
                e * ((outer[1] * outer[0].powi(3) - inner[1] * inner[0].powi(3)) / 12.0)
            }
            Section::CompositeBox {
                outer,
                wall,
                wall_e,
                fill_e,
                ..
            } => {
                let i_outer = outer[1] * outer[0].powi(3) / 12.0;
                let wi = outer[0] - 2.0 * wall;
                let hi = outer[1] - 2.0 * wall;
                let i_inner = hi * wi.powi(3) / 12.0;
                wall_e * (i_outer - i_inner) + fill_e * i_inner
            }
        }
    }
}

/// A structural beam member (axis).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Beam {
    pub length_mm: f64,
    pub section: Section,
    pub e_mpa: f64,
    pub rho_g_cm3: f64,
    /// Number of parallel beams sharing the load (e.g. 2 Y beams).
    #[serde(default = "one")]
    pub count: usize,
}
fn one() -> usize {
    1
}

/// The gantry structural layout (load path: tool → Z ram → X bridge → Y beams → frame).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Gantry {
    pub x_bridge: Beam,
    pub y_beams: Beam,
    pub z_ram_stiffness_n_um: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Rails {
    pub stiffness_n_um: f64,
    pub blocks_in_path: usize,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Screws {
    pub root_dia_mm: f64,
    pub length_mm: f64,
    pub e_mpa: f64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Spindle {
    pub mass_kg: f64,
    pub power_kw: f64,
}

/// A complete machine plant — ANY spec loads (Ian's Duet is one instance).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MachinePlant {
    pub name: String,
    /// Work envelope X×Y×Z (mm).
    pub envelope_mm: [f64; 3],
    /// Optional physical base/sub-plate dimensions X×Y×thickness (mm) when active `M208` travel is a
    /// sub-window of a larger structural bed (e.g. `300×320 mm` travel over a `600×600×15 mm` plate).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bed_plate_mm: Option<[f64; 3]>,
    pub gantry: Gantry,
    pub rails: Rails,
    pub screws: Screws,
    pub spindle: Spindle,
}

/// Simply-supported beam point-load compliance δ/F (mm/N) at position a, span L.
fn ss_compliance(a: f64, l: f64, ei: f64) -> f64 {
    let a = a.clamp(0.0, l);
    a * a * (l - a) * (l - a) / (3.0 * ei * l)
}

impl MachinePlant {
    /// Tool-point vertical compliance C_z(x,y) at a gantry position (µm/N). Position-dependent:
    /// X-bridge bending varies with x, Y-beam bending with y, plus lumped Z-ram/rail/screw terms.
    pub fn compliance_z_um_per_n(&self, x: f64, y: f64) -> f64 {
        let (ei_x, _, _) = self
            .gantry
            .x_bridge
            .section
            .ei_area_mass(self.gantry.x_bridge.e_mpa, self.gantry.x_bridge.rho_g_cm3);
        let (ei_y, _, _) = self
            .gantry
            .y_beams
            .section
            .ei_area_mass(self.gantry.y_beams.e_mpa, self.gantry.y_beams.rho_g_cm3);
        let c_x = ss_compliance(x, self.gantry.x_bridge.length_mm, ei_x);
        let c_y = ss_compliance(y, self.gantry.y_beams.length_mm, ei_y)
            / self.gantry.y_beams.count.max(1) as f64;
        let c_zram = 1.0 / (self.gantry.z_ram_stiffness_n_um * 1000.0);
        let c_rails = self.rails.blocks_in_path as f64 / (self.rails.stiffness_n_um * 1000.0);
        let screw_a = std::f64::consts::PI * (self.screws.root_dia_mm / 2.0).powi(2);
        let c_screw = 1.0 / (self.screws.e_mpa * screw_a / self.screws.length_mm);
        (c_x + c_y + c_zram + c_rails + c_screw) * 1e3 // mm/N → µm/N
    }

    /// Tool-point lateral X compliance C_x(x) (µm/N): X-bridge weak-axis bending (resists X force)
    /// plus a lumped lateral rail term. Position-dependent along the bridge.
    pub fn compliance_x_um_per_n(&self, x: f64, _y: f64) -> f64 {
        let ei_xw = self
            .gantry
            .x_bridge
            .section
            .ei_weak(self.gantry.x_bridge.e_mpa);
        let c_bridge = ss_compliance(x, self.gantry.x_bridge.length_mm, ei_xw);
        let c_rails = self.rails.blocks_in_path as f64 / (self.rails.stiffness_n_um * 1000.0);
        (c_bridge + c_rails) * 1e3
    }

    /// Tool-point lateral Y compliance C_y(y) (µm/N): Y-beam weak-axis bending (the gantry Y drive)
    /// shared across the parallel beams, plus a lumped lateral rail term.
    pub fn compliance_y_um_per_n(&self, _x: f64, y: f64) -> f64 {
        let ei_yw = self
            .gantry
            .y_beams
            .section
            .ei_weak(self.gantry.y_beams.e_mpa);
        let c_beam = ss_compliance(y, self.gantry.y_beams.length_mm, ei_yw)
            / self.gantry.y_beams.count.max(1) as f64;
        let c_rails = self.rails.blocks_in_path as f64 / (self.rails.stiffness_n_um * 1000.0);
        (c_beam + c_rails) * 1e3
    }

    /// Compliance color-map grid over the X×Y envelope (row-major y then x), µm/N.
    pub fn compliance_map(&self, nx: usize, ny: usize) -> ComplianceMap {
        self.compliance_map_axis(nx, ny, 2)
    }

    /// Directional compliance map: axis 0 = X, 1 = Y, 2 = Z.
    pub fn compliance_map_axis(&self, nx: usize, ny: usize, axis: usize) -> ComplianceMap {
        let mut values = Vec::with_capacity(nx * ny);
        let (mut min, mut max) = (f64::INFINITY, f64::NEG_INFINITY);
        for iy in 0..ny {
            let y = self.envelope_mm[1] * iy as f64 / (ny - 1).max(1) as f64;
            for ix in 0..nx {
                let x = self.envelope_mm[0] * ix as f64 / (nx - 1).max(1) as f64;
                let c = match axis {
                    0 => self.compliance_x_um_per_n(x, y),
                    1 => self.compliance_y_um_per_n(x, y),
                    _ => self.compliance_z_um_per_n(x, y),
                };
                min = min.min(c);
                max = max.max(c);
                values.push(c);
            }
        }
        ComplianceMap {
            nx,
            ny,
            envelope_mm: [self.envelope_mm[0], self.envelope_mm[1]],
            values,
            min,
            max,
        }
    }

    /// Estimated natural frequencies (Hz): gantry vertical (X-bridge + spindle mass), bare X/Y beam
    /// first bending. Reduced-order estimates (need tap-test for the true FRF).
    pub fn modes(&self) -> Vec<Mode> {
        let (ei_x, _, m_x) = self
            .gantry
            .x_bridge
            .section
            .ei_area_mass(self.gantry.x_bridge.e_mpa, self.gantry.x_bridge.rho_g_cm3);
        let (ei_y, _, m_y) = self
            .gantry
            .y_beams
            .section
            .ei_area_mass(self.gantry.y_beams.e_mpa, self.gantry.y_beams.rho_g_cm3);
        let lx = self.gantry.x_bridge.length_mm / 1000.0;
        let ly = self.gantry.y_beams.length_mm / 1000.0;
        let k_bridge = 48.0 * ei_x * 1e-6 / lx.powi(3); // N/m
        let f_gantry =
            (1.0 / std::f64::consts::TAU) * (k_bridge / self.spindle.mass_kg.max(0.1)).sqrt();
        let f_x = (std::f64::consts::PI / 2.0) * (ei_x * 1e-6 / (m_x * lx.powi(4))).sqrt();
        let f_y = (std::f64::consts::PI / 2.0) * (ei_y * 1e-6 / (m_y * ly.powi(4))).sqrt();
        vec![
            Mode {
                name: "gantry vertical (X-bridge + spindle)".into(),
                freq_hz: f_gantry,
                basis: "k=48EI/L³, spindle mass".into(),
            },
            Mode {
                name: "X-bridge 1st bending (bare)".into(),
                freq_hz: f_x,
                basis: "π/2·sqrt(EI/ρA L⁴)".into(),
            },
            Mode {
                name: "Y-beam 1st bending (bare)".into(),
                freq_hz: f_y,
                basis: "π/2·sqrt(EI/ρA L⁴)".into(),
            },
        ]
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ComplianceMap {
    pub nx: usize,
    pub ny: usize,
    pub envelope_mm: [f64; 2],
    pub values: Vec<f64>,
    pub min: f64,
    pub max: f64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Mode {
    pub name: String,
    pub freq_hz: f64,
    pub basis: String,
}

/// Cutting tool model.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolModel {
    pub diameter_mm: f64,
    pub stickout_mm: f64,
    pub e_mpa: f64,
    #[serde(default = "two")]
    pub flutes: usize,
}
fn two() -> usize {
    2
}
impl ToolModel {
    /// Tool cantilever compliance (µm/N).
    pub fn compliance_um_per_n(&self) -> f64 {
        let i = std::f64::consts::PI * self.diameter_mm.powi(4) / 64.0;
        self.stickout_mm.powi(3) / (3.0 * self.e_mpa * i) * 1e3
    }
}

impl Default for ToolModel {
    /// The workbench default tool: 2 mm carbide endmill, 10 mm stickout.
    fn default() -> Self {
        ToolModel {
            diameter_mm: 2.0,
            stickout_mm: 10.0,
            e_mpa: 600_000.0,
            flutes: 2,
        }
    }
}

/// Cutting force parameters (specific cutting energy + engagement).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Cutting {
    pub kc_mpa: f64,
    pub ap_mm: f64,
    pub fz_mm: f64, // axial depth & feed/tooth
    pub plunge_ap_mm: f64,
    pub plunge_fz_mm: f64, // plunge/helix engagement
    /// Optional spindle speed (RPM); if absent, parsed from `M3 S…` in G-code or defaulted to 11,000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rpm: Option<f64>,
}
impl Default for Cutting {
    /// The workbench default cutting params (Al 6061, light cut).
    fn default() -> Self {
        Cutting {
            kc_mpa: 900.0,
            ap_mm: 0.5,
            fz_mm: 0.03,
            plunge_ap_mm: 1.0,
            plunge_fz_mm: 0.04,
            rpm: None,
        }
    }
}

/// Simulated thermistor readings for the thermal-drift compensation loop (loop 2). Real sensors are
/// Tier 4 (Ian's hardware); until then these are editable inputs and the drift is the α·L·ΔT law
/// with assumed CTE priors (fitted later). G10-compatible slow work offsets, not dynamic correction.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ThermalState {
    pub spindle_c: f64,
    pub gantry_c: f64,
    pub bed_c: f64,
    pub screw_c: f64,
    #[serde(default = "default_ref_c")]
    pub reference_c: f64,
    /// CTE priors (1/°C): Al ~23e-6, steel ~12e-6. Assumed; measure to fit.
    #[serde(default = "default_alpha_al")]
    pub alpha_al: f64,
    #[serde(default = "default_alpha_steel")]
    pub alpha_steel: f64,
    /// Effective spindle growth length (mm) for the Z drift.
    #[serde(default = "default_spindle_len")]
    pub spindle_len_mm: f64,
}
fn default_ref_c() -> f64 {
    20.0
}
fn default_alpha_al() -> f64 {
    23e-6
}
fn default_alpha_steel() -> f64 {
    12e-6
}
fn default_spindle_len() -> f64 {
    100.0
}
impl Default for ThermalState {
    /// Reference state: everything at 20 °C → zero drift.
    fn default() -> Self {
        ThermalState {
            spindle_c: 20.0,
            gantry_c: 20.0,
            bed_c: 20.0,
            screw_c: 20.0,
            reference_c: 20.0,
            alpha_al: 23e-6,
            alpha_steel: 12e-6,
            spindle_len_mm: 100.0,
        }
    }
}

/// Thermal-drift tool-point offset (µm) at position (x,y,z): the α·L·ΔT expansion law. X drift scales
/// with the Al X-bridge expansion along x; Y drift with the Al bed expansion along y; Z drift is the
/// steel spindle growth plus screw expansion. Assumed CTE priors; the dominant bed-scale error
/// (~69 µm over 600 mm Al at +5 °C). Added to the mechanical deflection in `compensate`.
pub fn thermal_offset_um(
    plant: &MachinePlant,
    t: &ThermalState,
    x: f64,
    y: f64,
    z: f64,
) -> [f64; 3] {
    let dt_gantry = t.gantry_c - t.reference_c;
    let dt_bed = t.bed_c - t.reference_c;
    let dt_spindle = t.spindle_c - t.reference_c;
    let dt_screw = t.screw_c - t.reference_c;
    let dx = t.alpha_al * x * dt_gantry * 1e3; // mm → µm
    let dy = t.alpha_al * y * dt_bed * 1e3;
    let dz = (t.alpha_steel * t.spindle_len_mm * dt_spindle
        + t.alpha_steel * z.max(0.0) * dt_screw)
        * 1e3;
    let _ = plant;
    [dx, dy, dz]
}

/// Per-segment radial/axial milling engagement classification from the 2D swept-disk Z-buffer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CutMode {
    #[default]
    Rapid,
    /// Feed move above or inside already-cleared stock (`woc_frac == 0`).
    Air,
    /// Pure axial plunge into uncut material (`ds_xy ≈ 0`, `dz < 0`).
    Plunge,
    /// Buried slot (`woc_frac >= 0.85`, ~180° wrap) combined with downward axial ramp (`dz < -0.001`).
    SlotRamp,
    /// Level buried slot (`woc_frac >= 0.85`, `dz >= -0.001`).
    Slot,
    /// Open-side down-milling (`woc_frac < 0.85`, thick-to-thin chip, clean shear).
    Climb,
    /// Open-side up-milling (`woc_frac < 0.85`, zero-thickness rubbing entry + exit cusp/nod reversal).
    Conventional,
}

/// Toolpath-wide radial engagement, full-slot-ramp regenerative chatter hazard, and climb vs
/// conventional surface-finish diagnostics.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct EngagementSummary {
    pub spindle_rpm: f64,
    pub tooth_passing_hz: f64,
    pub slot_ramp_moves: usize,
    pub slot_moves: usize,
    pub chatter_hazard_moves: usize,
    pub open_step_chatter_moves: usize,
    pub max_chatter_risk: f64,
    pub max_open_step_chatter_risk: f64,
    pub mean_open_woc_pct: f64,
    pub climb_cutting_mm: f64,
    pub conventional_cutting_mm: f64,
    pub slot_cutting_mm: f64,
    pub climb_frac_pct: f64,
    pub conventional_frac_pct: f64,
    pub bidirectional_nod_risk: bool,
    pub mitigation_summary: String,
}

/// One compensated toolpath point.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CompPoint {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub deflection_um: f64, // uncompensated error magnitude (true plant)
    pub residual_um: f64,   // compensated error magnitude (model uncertainty)
    /// Per-axis uncompensated deflection (X, Y, Z) µm — mechanical + thermal.
    pub deflection_vec_um: [f64; 3],
    /// Per-axis compensated residual (X, Y, Z) µm.
    pub residual_vec_um: [f64; 3],
    pub cutting: bool,
    /// Swept-stock radial width-of-cut fraction `a_e / D` in `[0, 1]`.
    #[serde(default)]
    pub woc_frac: f64,
    /// Dimensionless zero-order regenerative + slot-ramp chatter utilization (`>= 1.0` = chatter hazard).
    #[serde(default)]
    pub chatter_risk: f64,
    /// Milling engagement regime (`rapid`, `air`, `plunge`, `slot_ramp`, `slot`, `climb`, `conventional`).
    #[serde(default)]
    pub cut_mode: CutMode,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CompStats {
    pub uncomp_rms_um: f64,
    pub uncomp_max_um: f64,
    pub comp_rms_um: f64,
    pub comp_max_um: f64,
    pub improvement_pct: f64,
    pub n_points: usize,
    pub n_cutting: usize,
}

/// The three nested compensation loops (status for the UI).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LoopStatus {
    pub precomp: String,
    pub thermal: String,
    pub capacitance: String,
}

/// Full compensation result for the workbench viz.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CompensationResult {
    pub compliance_map: ComplianceMap,
    /// Directional X / Y compliance maps (the Z map is `compliance_map`).
    pub compliance_map_x: ComplianceMap,
    pub compliance_map_y: ComplianceMap,
    pub modes: Vec<Mode>,
    pub points: Vec<CompPoint>,
    pub compensated_gcode: String,
    pub stats: CompStats,
    pub loops: LoopStatus,
    pub residual_floor_um: f64,
    /// Peak thermal-drift offset magnitude (µm) across the toolpath (0 when no thermal state).
    pub thermal_peak_um: f64,
    /// Swept-disk radial engagement, slot-ramp chatter hazard, and climb/conventional diagnostics.
    pub engagement: EngagementSummary,
}

/// Parse G0/G1 moves (G90 absolute, mm) into (x,y,z,feed,is_cutting,dz).
fn parse_moves(text: &str) -> Vec<(f64, f64, f64, f64, bool, f64)> {
    let mut out = Vec::new();
    let (mut x, mut y, mut z, mut feed) = (0.0, 0.0, 0.0, 0.0);
    for raw in text.lines() {
        let line = raw.split(';').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut g: Option<i32> = None;
        let (mut nx, mut ny, mut nz, mut nf) = (None, None, None, None);
        for tok in line.split_whitespace() {
            let mut c = tok.chars();
            let letter = c.next().unwrap_or(' ').to_ascii_uppercase();
            let v: f64 = c.as_str().parse().unwrap_or(f64::NAN);
            match letter {
                'G' => g = Some(v as i32),
                'X' => nx = Some(v),
                'Y' => ny = Some(v),
                'Z' => nz = Some(v),
                'F' => nf = Some(v),
                _ => {}
            }
        }
        let g = match g {
            Some(g) => g,
            None => continue,
        };
        if g != 0 && g != 1 {
            continue;
        }
        let pz = z;
        if let Some(v) = nx {
            x = v;
        }
        if let Some(v) = ny {
            y = v;
        }
        if let Some(v) = nz {
            z = v;
        }
        if let Some(v) = nf {
            feed = v;
        }
        out.push((x, y, z, feed, g == 1, z - pz));
    }
    out
}

/// Parse spindle RPM (`S…`) and rotation sense (`M3` CW = true, `M4` CCW = false) from G-code.
fn parse_spindle_state(text: &str) -> (Option<f64>, bool) {
    let mut rpm: Option<f64> = None;
    let mut cw = true;
    for raw in text.lines() {
        let line = raw.split(';').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        for tok in line.split_whitespace() {
            let mut c = tok.chars();
            let letter = c.next().unwrap_or(' ').to_ascii_uppercase();
            if let Ok(v) = c.as_str().parse::<f64>() {
                match letter {
                    'M' if v as i32 == 3 => cw = true,
                    'M' if v as i32 == 4 => cw = false,
                    'S' if v > 0.0 => rpm = Some(v),
                    _ => {}
                }
            }
        }
    }
    (rpm, cw)
}

/// Evaluate per-move radial engagement (`woc_frac`), `CutMode` (`SlotRamp`, `Slot`, `Climb`,
/// `Conventional`, `Plunge`, `Air`), and zero-order Altintas regenerative + buried slot-ramp
/// chatter utilization (`chatter_risk >= 1.0` = chatter hazard) via a 2D swept-disk stock Z-buffer.
fn analyze_engagement(
    plant: &MachinePlant,
    tool: &ToolModel,
    cutting: &Cutting,
    gcode: &str,
    moves: &[(f64, f64, f64, f64, bool, f64)],
) -> (Vec<(f64, f64, CutMode)>, EngagementSummary) {
    let (gcode_rpm, spindle_cw) = parse_spindle_state(gcode);
    let rpm = cutting
        .rpm
        .unwrap_or_else(|| gcode_rpm.unwrap_or(11_000.0))
        .max(100.0);
    let tooth_passing_hz = rpm * (tool.flutes.max(1) as f64) / 60.0;
    let mut per_move = vec![(0.0, 0.0, CutMode::Rapid); moves.len()];
    let r = (0.5 * tool.diameter_mm).max(0.05);

    // Build move segments `(x0, y0, z0) -> (x1, y1, z1, is_cut, dz)`.
    let mut segs = Vec::with_capacity(moves.len());
    let (mut px, mut py, mut pz) = (0.0, 0.0, 0.0);
    let mut has_cut = false;
    let (mut xmin, mut xmax) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut ymin, mut ymax) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut min_cut_z, mut max_horiz_cut_z) = (f64::INFINITY, f64::NEG_INFINITY);

    for &(x, y, z, _feed, is_cut, dz) in moves {
        segs.push((px, py, pz, x, y, z, is_cut, dz));
        if is_cut {
            has_cut = true;
            xmin = xmin.min(px).min(x);
            xmax = xmax.max(px).max(x);
            ymin = ymin.min(py).min(y);
            ymax = ymax.max(py).max(y);
            min_cut_z = min_cut_z.min(z);
            let ds_xy = (x - px).hypot(y - py);
            if ds_xy > 1e-3 && dz.abs() < 1e-3 {
                max_horiz_cut_z = max_horiz_cut_z.max(z);
            }
        }
        px = x;
        py = y;
        pz = z;
    }

    if !has_cut || !xmin.is_finite() || !min_cut_z.is_finite() {
        return (
            per_move,
            EngagementSummary {
                spindle_rpm: rpm,
                tooth_passing_hz,
                mitigation_summary: "No cutting moves in toolpath.".into(),
                ..Default::default()
            },
        );
    }

    // Single-plane skim pass (e.g. Pass 2 at Z=-0.60 with ap=0.30, or Finish at Z=-0.65 with ap=0.05)
    // vs multi-depth Z-level pocketing:
    let single_level = max_horiz_cut_z.is_finite()
        && (max_horiz_cut_z - min_cut_z).abs() <= 0.25 * cutting.ap_mm.max(0.01);
    let z_stock_top = if single_level {
        (min_cut_z + cutting.ap_mm.max(0.01)).min(0.0)
    } else if max_horiz_cut_z.is_finite() {
        (max_horiz_cut_z + cutting.ap_mm.max(0.01)).max(0.0)
    } else {
        0.0
    };

    let span_xy = (xmax - xmin).max(ymax - ymin).max(2.0 * r);
    let ds = (tool.diameter_mm / 16.0).max(0.10).max(span_xy / 640.0);
    let x0_grid = xmin - r - 2.0 * ds;
    let y0_grid = ymin - r - 2.0 * ds;
    let x1_grid = xmax + r + 2.0 * ds;
    let y1_grid = ymax + r + 2.0 * ds;
    let gx = (((x1_grid - x0_grid) / ds).ceil() as usize + 1).clamp(4, 900);
    let gy = (((y1_grid - y0_grid) / ds).ceil() as usize + 1).clamp(4, 900);
    let mut stock_z = vec![z_stock_top as f32; gx * gy];
    let r2 = r * r;

    let chatter_util = |mx: f64, my: f64, woc_frac: f64, dz: f64, ds_xy: f64| -> f64 {
        if woc_frac <= 1e-6 || cutting.ap_mm <= 0.0 {
            return 0.0;
        }
        // High-frequency spindle-nose/collet nod (0.035 µm/N prior) + tool cantilever + residual
        // bridge coupling, evaluated against Altintas zero-order regenerative limit (ζ = 0.045)
        // with full-slot confinement (`woc >= 0.85`) and simultaneous axial-ramp end-tooth coupling.
        let c_gantry_xy = plant
            .compliance_x_um_per_n(mx, my)
            .max(plant.compliance_y_um_per_n(mx, my));
        let c_chat_um_n = 0.035 + 1.35 * tool.compliance_um_per_n() + 0.08 * c_gantry_xy;
        let zeta = 0.045;
        let neg_re_g_mm_n = (c_chat_um_n * 1e-3) / (4.0 * zeta);
        let nf_avg = (tool.flutes.max(1) as f64) * 0.5;
        let ap_zero_mm = 1.0 / (2.0 * cutting.kc_mpa.max(1.0) * nf_avg * neg_re_g_mm_n).max(1e-9);
        let k_radial = woc_frac.powf(1.35);
        let k_slot = 1.0 + 0.35 * ((woc_frac - 0.85) / 0.15).clamp(0.0, 1.0);
        let k_ramp = if dz < -1e-3 {
            let ramp_deg = (-dz).atan2(ds_xy.max(1e-3)).to_degrees();
            1.0 + (0.85 + 0.15 * ramp_deg.min(10.0)) * woc_frac.powi(2)
        } else {
            1.0
        };
        let k_rpm = (rpm / 11_000.0).clamp(0.82, 1.15).sqrt();
        (cutting.ap_mm / ap_zero_mm) * k_radial * k_slot * k_ramp * k_rpm
    };

    let mut slot_ramp_moves = 0usize;
    let mut slot_moves = 0usize;
    let mut chatter_hazard_moves = 0usize;
    let mut open_step_chatter_moves = 0usize;
    let mut max_chatter_risk = 0.0_f64;
    let mut max_open_step_chatter_risk = 0.0_f64;
    let mut open_woc_len_sum = 0.0_f64;
    let mut open_woc_weight = 0.0_f64;
    let mut climb_cutting_mm = 0.0_f64;
    let mut conventional_cutting_mm = 0.0_f64;
    let mut slot_cutting_mm = 0.0_f64;

    for (mi, &(x0, y0, z0, x1, y1, z1, is_cut, dz)) in segs.iter().enumerate() {
        if !is_cut {
            per_move[mi] = (0.0, 0.0, CutMode::Rapid);
            continue;
        }
        let dx = x1 - x0;
        let dy = y1 - y0;
        let ds_xy = dx.hypot(dy);

        if ds_xy < 1e-4 {
            let ix_lo = (((x1 - r - x0_grid) / ds).floor().max(0.0) as usize).min(gx - 1);
            let ix_hi = (((x1 + r - x0_grid) / ds).ceil().max(0.0) as usize).min(gx - 1);
            let iy_lo = (((y1 - r - y0_grid) / ds).floor().max(0.0) as usize).min(gy - 1);
            let iy_hi = (((y1 + r - y0_grid) / ds).ceil().max(0.0) as usize).min(gy - 1);
            let (mut engaged, mut disk_tot) = (0usize, 0usize);
            for iy in iy_lo..=iy_hi {
                let cy_cell = y0_grid + iy as f64 * ds;
                for ix in ix_lo..=ix_hi {
                    let cx_cell = x0_grid + ix as f64 * ds;
                    if (cx_cell - x1).powi(2) + (cy_cell - y1).powi(2) <= r2 {
                        disk_tot += 1;
                        let idx = iy * gx + ix;
                        if f64::from(stock_z[idx]) > z1 + 1e-4 {
                            engaged += 1;
                            stock_z[idx] = z1 as f32;
                        }
                    }
                }
            }
            if dz < -1e-3 && engaged > 0 {
                let woc_frac = (engaged as f64 / disk_tot.max(1) as f64).clamp(0.0, 1.0);
                let risk = chatter_util(x1, y1, woc_frac, dz, 0.0);
                max_chatter_risk = max_chatter_risk.max(risk);
                if risk >= 1.0 {
                    chatter_hazard_moves += 1;
                }
                per_move[mi] = (woc_frac, risk, CutMode::Plunge);
            } else {
                per_move[mi] = (0.0, 0.0, CutMode::Air);
            }
            continue;
        }

        let ux = dx / ds_xy;
        let uy = dy / ds_xy;
        let n_right = if spindle_cw { (uy, -ux) } else { (-uy, ux) };
        let x_lo = x0.min(x1) - r;
        let x_hi = x0.max(x1) + r;
        let y_lo = y0.min(y1) - r;
        let y_hi = y0.max(y1) + r;
        let ix_lo = (((x_lo - x0_grid) / ds).floor().max(0.0) as usize).min(gx - 1);
        let ix_hi = (((x_hi - x0_grid) / ds).ceil().max(0.0) as usize).min(gx - 1);
        let iy_lo = (((y_lo - y0_grid) / ds).floor().max(0.0) as usize).min(gy - 1);
        let iy_hi = (((y_hi - y0_grid) / ds).ceil().max(0.0) as usize).min(gy - 1);

        let n_bins = ((ds_xy / r.max(1.0)).ceil() as usize).clamp(1, 32);
        let mut bin_s_min = vec![f64::INFINITY; n_bins];
        let mut bin_s_max = vec![f64::NEG_INFINITY; n_bins];
        let mut bin_count = vec![0usize; n_bins];
        let mut s_weighted_sum = 0.0_f64;
        let mut total_engaged_cells = 0usize;
        let inv_len2 = 1.0 / (ds_xy * ds_xy);

        for iy in iy_lo..=iy_hi {
            let py_cell = y0_grid + iy as f64 * ds;
            for ix in ix_lo..=ix_hi {
                let px_cell = x0_grid + ix as f64 * ds;
                let t_proj =
                    (((px_cell - x0) * dx + (py_cell - y0) * dy) * inv_len2).clamp(0.0, 1.0);
                let qx = x0 + t_proj * dx;
                let qy = y0 + t_proj * dy;
                let rx = px_cell - qx;
                let ry = py_cell - qy;
                if rx * rx + ry * ry <= r2 + 1e-9 {
                    let cz = z0 + t_proj * dz;
                    let idx = iy * gx + ix;
                    if f64::from(stock_z[idx]) > cz + 1e-4 {
                        let s_r = rx * n_right.0 + ry * n_right.1;
                        let bi = ((t_proj * n_bins as f64).floor() as usize).min(n_bins - 1);
                        bin_s_min[bi] = bin_s_min[bi].min(s_r);
                        bin_s_max[bi] = bin_s_max[bi].max(s_r);
                        bin_count[bi] += 1;
                        s_weighted_sum += s_r;
                        total_engaged_cells += 1;
                        stock_z[idx] = cz as f32;
                    }
                }
            }
        }

        let mut step_wocs: Vec<f64> = (0..n_bins)
            .filter(|&b| bin_count[b] > 0)
            .map(|b| {
                // Cell centers span `[s_min, s_max]`; add `0.5 * ds` when strictly interior to `[-r, r]`
                // and clamp to `[0, 1]` so full-capsule hits (`[-r, +r]`) evaluate to `1.000`.
                let span = (bin_s_max[b] - bin_s_min[b] + ds).min(2.0 * r);
                (span / (2.0 * r)).clamp(0.0, 1.0)
            })
            .collect();

        if step_wocs.is_empty() || total_engaged_cells == 0 {
            per_move[mi] = (0.0, 0.0, CutMode::Air);
            continue;
        }

        step_wocs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let woc_frac = step_wocs[step_wocs.len() / 2];
        let mean_s = s_weighted_sum / total_engaged_cells as f64;
        let mx = 0.5 * (x0 + x1);
        let my = 0.5 * (y0 + y1);
        let risk = chatter_util(mx, my, woc_frac, dz, ds_xy);

        let mode = if woc_frac >= 0.85 {
            slot_cutting_mm += ds_xy;
            if dz < -1e-3 {
                slot_ramp_moves += 1;
                CutMode::SlotRamp
            } else {
                slot_moves += 1;
                CutMode::Slot
            }
        } else {
            max_open_step_chatter_risk = max_open_step_chatter_risk.max(risk);
            if risk >= 1.0 {
                open_step_chatter_moves += 1;
            }
            if woc_frac >= 0.25 {
                open_woc_len_sum += woc_frac * 100.0 * ds_xy;
                open_woc_weight += ds_xy;
            }
            if mean_s >= 0.0 {
                climb_cutting_mm += ds_xy;
                CutMode::Climb
            } else {
                conventional_cutting_mm += ds_xy;
                CutMode::Conventional
            }
        };

        max_chatter_risk = max_chatter_risk.max(risk);
        if risk >= 1.0 {
            chatter_hazard_moves += 1;
        }
        per_move[mi] = (woc_frac, risk, mode);
    }

    let open_total = climb_cutting_mm + conventional_cutting_mm;
    let (climb_frac_pct, conventional_frac_pct) = if open_total > 1e-6 {
        (
            100.0 * climb_cutting_mm / open_total,
            100.0 * conventional_cutting_mm / open_total,
        )
    } else {
        (0.0, 0.0)
    };
    let bidirectional_nod_risk =
        open_total > tool.diameter_mm && climb_frac_pct > 5.0 && conventional_frac_pct > 5.0;
    let mean_open_woc_pct = if open_woc_weight > 1e-6 {
        open_woc_len_sum / open_woc_weight
    } else {
        0.0
    };

    let mitigation_summary = match (chatter_hazard_moves > 0, bidirectional_nod_risk) {
        (true, true) => format!(
            "Chatter hazard on {chatter_hazard_moves} move(s) (peak {max_chatter_risk:.2}x; {slot_ramp_moves} buried 100%-WOC ramp): helical/open entry or shallower peel feed avoids 180 deg slot-ramp coupling; zig-zag conventional passes ({conventional_frac_pct:.0}%) risk top-edge whiskers & spindle-nod shade banding (use unidirectional climb for finish)."
        ),
        (true, false) => format!(
            "Chatter hazard on {chatter_hazard_moves} move(s) (peak {max_chatter_risk:.2}x; {slot_ramp_moves} buried 100%-WOC ramp): avoid ramping inside a 100%-WOC wall slot (helical-enter interior, peel first slot at reduced feed/depth, or step spindle RPM ~15%)."
        ),
        (false, true) => format!(
            "Engagement chatter-free (peak {max_chatter_risk:.2}x < 1.0x), but bidirectional zig-zag mixes {climb_frac_pct:.0}% climb with {conventional_frac_pct:.0}% conventional passes -> add unidirectional climb skim to eliminate cusp whiskers & spindle-nod shade banding."
        ),
        (false, false) => format!(
            "Chatter-free across toolpath (peak {max_chatter_risk:.2}x < 1.0x) with unidirectional climb milling ({climb_frac_pct:.0}% climb, {conventional_frac_pct:.0}% conventional)."
        ),
    };

    (
        per_move,
        EngagementSummary {
            spindle_rpm: rpm,
            tooth_passing_hz,
            slot_ramp_moves,
            slot_moves,
            chatter_hazard_moves,
            open_step_chatter_moves,
            max_chatter_risk,
            max_open_step_chatter_risk,
            mean_open_woc_pct,
            climb_cutting_mm,
            conventional_cutting_mm,
            slot_cutting_mm,
            climb_frac_pct,
            conventional_frac_pct,
            bidirectional_nod_risk,
            mitigation_summary,
        },
    )
}

/// Pre-compensate a toolpath against a machine plant + tool. Predicts the per-axis deflection vector
/// at each point (cut-force components × position-dependent directional machine compliance + tool
/// compliance, plus the thermal-drift offset when a `ThermalState` is supplied), offsets the G-code
/// X/Y/Z by the inverse prediction, and reports the residual against a calibration uncertainty
/// (`model_error_frac`, e.g. 0.15 = the model mis-estimates deflection by 15%). Model-accuracy-limited
/// simulation. Cut-force component split Fx:Fy:Fz = 0.5:0.3:0.7 is a named milling assumption.
#[allow(clippy::too_many_arguments)]
pub fn compensate(
    plant: &MachinePlant,
    tool: &ToolModel,
    cutting: &Cutting,
    gcode: &str,
    model_error_frac: f64,
    map_nx: usize,
    map_ny: usize,
    thermal: Option<&ThermalState>,
) -> CompensationResult {
    let moves = parse_moves(gcode);
    let (move_eng, engagement) = analyze_engagement(plant, tool, cutting, gcode, &moves);
    let c_tool = tool.compliance_um_per_n();
    let mut points = Vec::with_capacity(moves.len());
    let mut comp_lines: Vec<String> = vec![
        "; PRE-COMPENSATED by fieldsmith Machine Twin (machine model + tool deflection + thermal)."
            .into(),
        "; Model-accuracy-limited simulation; offset X/Y/Z by -predicted deflection.".into(),
    ];
    let (mut u_sum, mut u_max, mut c_sum, mut c_max) = (0.0, 0.0_f64, 0.0, 0.0_f64);
    let (mut n, mut ncut) = (0usize, 0usize);
    let mut thermal_peak = 0.0_f64;
    let mut mi = 0;
    for raw in gcode.lines() {
        let line = raw.split(';').next().unwrap_or("").trim();
        let is_move = (line.starts_with("G0") || line.starts_with("G1"))
            && line
                .as_bytes()
                .get(2)
                .map(|b| *b == b' ' || *b == b'\t')
                .unwrap_or(false);
        if is_move && mi < moves.len() {
            let (x, y, z, feed, is_cut, dz) = moves[mi];
            let force = if !is_cut {
                0.0
            } else if dz < -0.01 {
                cutting.kc_mpa * cutting.plunge_ap_mm * cutting.plunge_fz_mm * 1.5
            } else {
                cutting.kc_mpa * cutting.ap_mm * cutting.fz_mm * 1.5
            };
            let (fx, fy, fz) = (force * 0.5, force * 0.3, force * 0.7);
            let cx = plant.compliance_x_um_per_n(x, y) + c_tool;
            let cy = plant.compliance_y_um_per_n(x, y) + c_tool;
            let cz = plant.compliance_z_um_per_n(x, y) + c_tool;
            let th = match thermal {
                Some(t) => thermal_offset_um(plant, t, x, y, z),
                None => [0.0, 0.0, 0.0],
            };
            let defl_vec = [fx * cx + th[0], fy * cy + th[1], fz * cz + th[2]];
            let defl = (defl_vec[0].powi(2) + defl_vec[1].powi(2) + defl_vec[2].powi(2)).sqrt();
            let pred_vec = [
                defl_vec[0] * (1.0 + model_error_frac),
                defl_vec[1] * (1.0 + model_error_frac),
                defl_vec[2] * (1.0 + model_error_frac),
            ];
            let res_vec = [
                defl_vec[0] - pred_vec[0],
                defl_vec[1] - pred_vec[1],
                defl_vec[2] - pred_vec[2],
            ];
            let residual = (res_vec[0].powi(2) + res_vec[1].powi(2) + res_vec[2].powi(2)).sqrt();
            let th_mag = (th[0].powi(2) + th[1].powi(2) + th[2].powi(2)).sqrt();
            thermal_peak = thermal_peak.max(th_mag);
            let (woc_frac, chatter_risk, cut_mode) = move_eng[mi];
            points.push(CompPoint {
                x,
                y,
                z,
                deflection_um: defl,
                residual_um: residual,
                deflection_vec_um: defl_vec,
                residual_vec_um: res_vec,
                cutting: is_cut,
                woc_frac,
                chatter_risk,
                cut_mode,
            });
            if is_cut {
                u_sum += defl * defl;
                u_max = u_max.max(defl);
                c_sum += residual * residual;
                c_max = c_max.max(residual);
                ncut += 1;
            }
            n += 1;
            let xc = x - pred_vec[0] / 1000.0;
            let yc = y - pred_vec[1] / 1000.0;
            let zc = z - pred_vec[2] / 1000.0;
            let gstr = if is_cut { "G1" } else { "G0" };
            comp_lines.push(format!("{gstr} X{xc:.4} Y{yc:.4} Z{zc:.4} F{feed:.0}"));
            mi += 1;
        } else {
            comp_lines.push(raw.to_string());
        }
    }
    let u_rms = if ncut > 0 {
        (u_sum / ncut as f64).sqrt()
    } else {
        0.0
    };
    let c_rms = if ncut > 0 {
        (c_sum / ncut as f64).sqrt()
    } else {
        0.0
    };
    let improvement = if u_rms > 0.0 {
        (1.0 - c_rms / u_rms) * 100.0
    } else {
        0.0
    };
    CompensationResult {
        compliance_map: plant.compliance_map_axis(map_nx, map_ny, 2),
        compliance_map_x: plant.compliance_map_axis(map_nx, map_ny, 0),
        compliance_map_y: plant.compliance_map_axis(map_nx, map_ny, 1),
        modes: plant.modes(),
        points,
        compensated_gcode: comp_lines.join("\n") + "\n",
        stats: CompStats {
            uncomp_rms_um: u_rms,
            uncomp_max_um: u_max,
            comp_rms_um: c_rms,
            comp_max_um: c_max,
            improvement_pct: improvement,
            n_points: n,
            n_cutting: ncut,
        },
        loops: LoopStatus {
            precomp: "active (model-based X/Y/Z G-code offset)".into(),
            thermal: match thermal {
                Some(_) => "active (simulated thermistors, α·L·ΔT; fit Tier 4)".into(),
                None => "pending thermistors (Tier 4)".into(),
            },
            capacitance: "pending probe (Tier 4)".into(),
        },
        // Duet microstep floor: 1605 lead 5 mm / 200 steps / 16 microsteps ≈ 1.56 µm.
        residual_floor_um: 1.56,
        thermal_peak_um: thermal_peak,
        engagement,
    }
}

/// Ian's as-built Duet gantry (the V80 spec) as a default MachinePlant instance.
pub fn duet_home_made() -> MachinePlant {
    MachinePlant {
        name: "Ian's home-made Duet gantry (as-built)".into(),
        envelope_mm: [600.0, 600.0, 100.0],
        bed_plate_mm: None,
        gantry: Gantry {
            x_bridge: Beam {
                length_mm: 600.0,
                section: Section::HollowBox {
                    outer: [40.0, 80.0],
                    inner: [30.0, 70.0],
                },
                e_mpa: 69_000.0,
                rho_g_cm3: 2.70,
                count: 1,
            },
            y_beams: Beam {
                length_mm: 700.0,
                section: Section::CompositeBox {
                    outer: [100.0, 140.0],
                    wall: 3.0,
                    wall_e: 200_000.0,
                    fill_e: 35_000.0,
                    fill_rho: 2.30,
                },
                e_mpa: 200_000.0,
                rho_g_cm3: 7.85,
                count: 2,
            },
            z_ram_stiffness_n_um: 60.0,
        },
        rails: Rails {
            stiffness_n_um: 150.0,
            blocks_in_path: 4,
        },
        screws: Screws {
            root_dia_mm: 13.5,
            length_mm: 700.0,
            e_mpa: 200_000.0,
        },
        spindle: Spindle {
            mass_kg: 6.0,
            power_kw: 3.0,
        },
    }
}

/// Ian's verified 2026-11-25 Duet 2 WiFi router (`M208 X0:300 Y0:320 Z0:100` active travel window
/// over the `600 × 600 × 15 mm` 6061-T6 base plate, `600 mm` X bridge, HTCNC `4.0KWS1` 4.0 kW
/// water-cooled spindle). Separate preset so V80/V81 `duet_home_made` numbers stay byte-identical.
pub fn duet_home_made_calibrated() -> MachinePlant {
    let mut p = duet_home_made();
    p.name = "Ian's Duet 2 WiFi (M208 300×320×100 mm, HTCNC 4.0 kW)".into();
    p.envelope_mm = [300.0, 320.0, 100.0];
    p.bed_plate_mm = Some([600.0, 600.0, 15.0]);
    p.spindle = Spindle {
        mass_kg: 6.5,
        power_kw: 4.0,
    };
    p
}

/// Verified 2026-11-25 6061-T6 surfacing tool: `⌀ 8.0 × 60 mm` 3-flute DLC carbide flat endmill
/// choked up to `~24 mm` stickout.
pub fn duet_6061_surfacing_tool() -> ToolModel {
    ToolModel {
        diameter_mm: 8.0,
        stickout_mm: 24.0,
        e_mpa: 600_000.0,
        flutes: 3,
    }
}

/// Verified 2026-11-25 6061-T6 surfacing rough/pass-2 cutting regime (`0.30 mm` axial DOC,
/// `11,000 RPM`, `1,500 mm/min` = `0.045 mm/tooth`, `F500` ramp).
pub fn duet_6061_surfacing_cutting() -> Cutting {
    Cutting {
        kc_mpa: 900.0,
        ap_mm: 0.30,
        fz_mm: 0.045,
        plunge_ap_mm: 0.30,
        plunge_fz_mm: 0.015,
        rpm: Some(11_000.0),
    }
}

/// Verified 2026-11-25 6061-T6 unidirectional `-X` climb finish regime (`0.05 mm` axial skim,
/// `12,000 RPM`, `1,600 mm/min` = `0.044 mm/tooth`, `5.0 mm` stepover).
pub fn duet_6061_finish_cutting() -> Cutting {
    Cutting {
        kc_mpa: 900.0,
        ap_mm: 0.05,
        fz_mm: 0.044,
        plunge_ap_mm: 0.05,
        plunge_fz_mm: 0.008,
        rpm: Some(12_000.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duet_compliance_map_center_weakest() {
        let p = duet_home_made();
        let center = p.compliance_z_um_per_n(300.0, 300.0);
        let corner = p.compliance_z_um_per_n(50.0, 50.0);
        assert!(center > corner, "center should be most compliant");
        // V80 reference: center ~147 µm/kN = 0.147 µm/N.
        assert!((center - 0.147).abs() < 0.02, "center compliance {center}");
        let map = p.compliance_map(11, 11);
        assert_eq!(map.values.len(), 121);
        assert!(map.max >= map.min);
    }

    #[test]
    fn compensation_reduces_error() {
        let p = duet_home_made();
        let tool = ToolModel {
            diameter_mm: 2.0,
            stickout_mm: 10.0,
            e_mpa: 600_000.0,
            flutes: 2,
        };
        let cutting = Cutting {
            kc_mpa: 900.0,
            ap_mm: 0.5,
            fz_mm: 0.03,
            plunge_ap_mm: 1.0,
            plunge_fz_mm: 0.04,
            rpm: None,
        };
        let gcode = "G21\nG90\nG0 X300 Y300 Z6 F2200\nG1 Z-1 F110\nG1 X350 Y300 Z-1 F420\nG1 X300 Y350 Z-1 F420\n";
        let r = compensate(&p, &tool, &cutting, gcode, 0.15, 11, 11, None);
        assert!(r.stats.uncomp_rms_um > 5.0, "uncompensated ~tens of um");
        assert!(
            r.stats.comp_rms_um < r.stats.uncomp_rms_um * 0.5,
            "compensation halves error"
        );
        assert!(r.compensated_gcode.contains("PRE-COMPENSATED"));
        assert_eq!(r.modes.len(), 3);
        // X/Y maps present and the G-code offsets all three axes.
        assert_eq!(r.compliance_map_x.values.len(), 121);
        assert_eq!(r.compliance_map_y.values.len(), 121);
        assert!(
            r.compensated_gcode.contains("Y300.0000") || r.compensated_gcode.contains("Y299."),
            "Y offset emitted"
        );
    }

    #[test]
    fn xy_compliance_positive_and_position_dependent() {
        let p = duet_home_made();
        let cx_center = p.compliance_x_um_per_n(300.0, 300.0);
        let cx_edge = p.compliance_x_um_per_n(50.0, 300.0);
        assert!(cx_center > 0.0 && cx_edge > 0.0);
        assert!(cx_center > cx_edge, "X-bridge midspan most compliant in X");
        let cy_center = p.compliance_y_um_per_n(300.0, 350.0);
        let cy_edge = p.compliance_y_um_per_n(300.0, 50.0);
        assert!(cy_center > cy_edge, "Y-beam midspan most compliant in Y");
    }

    #[test]
    fn thermal_drift_adds_offset_and_compensates() {
        let p = duet_home_made();
        let tool = ToolModel::default();
        let cutting = Cutting::default();
        let gcode = "G21\nG90\nG1 X600 Y600 Z-1 F420\n";
        // +5 °C gantry/bed/spindle over reference 20 °C.
        let hot = ThermalState {
            spindle_c: 25.0,
            gantry_c: 25.0,
            bed_c: 25.0,
            screw_c: 25.0,
            ..Default::default()
        };
        let off = thermal_offset_um(&p, &hot, 600.0, 600.0, 0.0);
        // Al bed-scale drift ~ 23e-6 * 600 * 5 * 1e3 = 69 µm.
        assert!(
            (off[0] - 69.0).abs() < 1.0,
            "X thermal drift ~69 µm, got {}",
            off[0]
        );
        assert!((off[1] - 69.0).abs() < 1.0, "Y thermal drift ~69 µm");
        let r_cold = compensate(&p, &tool, &cutting, gcode, 0.0, 5, 5, None);
        let r_hot = compensate(&p, &tool, &cutting, gcode, 0.0, 5, 5, Some(&hot));
        assert!(r_hot.thermal_peak_um > 60.0, "thermal peak recorded");
        assert!(
            r_hot.stats.uncomp_rms_um > r_cold.stats.uncomp_rms_um,
            "thermal adds error"
        );
        // With a perfect model (error 0) the thermal drift is fully compensated.
        assert!(
            r_hot.stats.comp_rms_um < 1e-6,
            "perfect model compensates thermal"
        );
        assert!(r_hot.loops.thermal.contains("active"));
    }

    #[test]
    fn duet_6061_surfacing_flags_row1_slot_ramp_chatter_and_zigzag_vs_climb_finish() {
        let p = duet_home_made_calibrated();
        assert_eq!(p.envelope_mm, [300.0, 320.0, 100.0]);
        assert_eq!(p.spindle.power_kw, 4.0);
        let tool = duet_6061_surfacing_tool();
        let cut_rough = duet_6061_surfacing_cutting();
        let gcode_zigzag = "\
G21\nG90\nM3 S11000\n\
G0 X4.0 Y4.0 Z0.2 F2400\n\
G1 X24.0 Y4.0 Z-0.600 F500\n\
G1 X4.0 Y4.0 F900\n\
G1 X296.0 Y4.0 F1500\n\
G1 Y9.5 F900\n\
G1 X4.0 Y9.5 F1500\n\
G1 Y15.0 F900\n\
G1 X296.0 Y15.0 F1500\n\
G1 Y20.5 F900\n\
G1 X4.0 Y20.5 F1500\n";
        let r_rough = compensate(&p, &tool, &cut_rough, gcode_zigzag, 0.15, 11, 11, None);
        assert_eq!(
            r_rough.engagement.slot_ramp_moves, 1,
            "Row 1 ramp flagged as SlotRamp"
        );
        assert_eq!(
            r_rough.engagement.chatter_hazard_moves, 1,
            "only Row 1 slot-ramp chatters"
        );
        assert_eq!(
            r_rough.engagement.open_step_chatter_moves, 0,
            "69% open stepovers stable"
        );
        assert!(r_rough.engagement.max_chatter_risk >= 1.0);
        assert!(r_rough.engagement.max_open_step_chatter_risk < 0.5);
        assert!(
            (r_rough.engagement.mean_open_woc_pct - 68.75).abs() < 3.0,
            "woc={}",
            r_rough.engagement.mean_open_woc_pct
        );
        assert!(
            r_rough.engagement.bidirectional_nod_risk,
            "zig-zag mixes -X climb and +X conventional"
        );

        let cut_finish = duet_6061_finish_cutting();
        let gcode_finish = "\
G21\nG90\nM3 S12000\n\
G0 X296.0 Y4.0 Z0.2 F3000\n\
G1 X280.0 Y4.0 Z-0.650 F300\n\
G1 X296.0 Y4.0 F600\n\
G1 X4.0 Y4.0 F1600\n\
G1 X10.0 Y4.0 Z0.200 F900\n\
G0 X296.0 Y4.0 F3000\n\
G1 Z-0.650 F600\n\
G1 Y9.0 F600\n\
G1 X4.0 Y9.0 F1600\n\
G1 X10.0 Y9.0 Z0.200 F900\n\
G0 X296.0 Y9.0 F3000\n\
G1 Z-0.650 F600\n\
G1 Y14.0 F600\n\
G1 X4.0 Y14.0 F1600\n";
        let r_fin = compensate(&p, &tool, &cut_finish, gcode_finish, 0.15, 11, 11, None);
        assert_eq!(
            r_fin.engagement.chatter_hazard_moves, 0,
            "0.05 mm skim finish is chatter-free"
        );
        assert_eq!(
            r_fin.engagement.conventional_cutting_mm, 0.0,
            "100% unidirectional -X climb"
        );
        assert!(!r_fin.engagement.bidirectional_nod_risk);
    }
}
