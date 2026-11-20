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
    CompositeBox { outer: [f64; 2], wall: f64, wall_e: f64, fill_e: f64, fill_rho: f64 },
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
            Section::CompositeBox { outer, wall, wall_e, fill_e, fill_rho } => {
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
fn one() -> usize { 1 }

/// The gantry structural layout (load path: tool → Z ram → X bridge → Y beams → frame).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Gantry {
    pub x_bridge: Beam,
    pub y_beams: Beam,
    pub z_ram_stiffness_n_um: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Rails { pub stiffness_n_um: f64, pub blocks_in_path: usize }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Screws { pub root_dia_mm: f64, pub length_mm: f64, pub e_mpa: f64 }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Spindle { pub mass_kg: f64, pub power_kw: f64 }

/// A complete machine plant — ANY spec loads (Ian's Duet is one instance).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MachinePlant {
    pub name: String,
    /// Work envelope X×Y×Z (mm).
    pub envelope_mm: [f64; 3],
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
        let (ei_x, _, _) = self.gantry.x_bridge.section.ei_area_mass(self.gantry.x_bridge.e_mpa, self.gantry.x_bridge.rho_g_cm3);
        let (ei_y, _, _) = self.gantry.y_beams.section.ei_area_mass(self.gantry.y_beams.e_mpa, self.gantry.y_beams.rho_g_cm3);
        let c_x = ss_compliance(x, self.gantry.x_bridge.length_mm, ei_x);
        let c_y = ss_compliance(y, self.gantry.y_beams.length_mm, ei_y) / self.gantry.y_beams.count.max(1) as f64;
        let c_zram = 1.0 / (self.gantry.z_ram_stiffness_n_um * 1000.0);
        let c_rails = self.rails.blocks_in_path as f64 / (self.rails.stiffness_n_um * 1000.0);
        let screw_a = std::f64::consts::PI * (self.screws.root_dia_mm / 2.0).powi(2);
        let c_screw = 1.0 / (self.screws.e_mpa * screw_a / self.screws.length_mm);
        (c_x + c_y + c_zram + c_rails + c_screw) * 1e3 // mm/N → µm/N
    }

    /// Compliance color-map grid over the X×Y envelope (row-major y then x), µm/N.
    pub fn compliance_map(&self, nx: usize, ny: usize) -> ComplianceMap {
        let mut values = Vec::with_capacity(nx * ny);
        let (mut min, mut max) = (f64::INFINITY, f64::NEG_INFINITY);
        for iy in 0..ny {
            let y = self.envelope_mm[1] * iy as f64 / (ny - 1).max(1) as f64;
            for ix in 0..nx {
                let x = self.envelope_mm[0] * ix as f64 / (nx - 1).max(1) as f64;
                let c = self.compliance_z_um_per_n(x, y);
                min = min.min(c);
                max = max.max(c);
                values.push(c);
            }
        }
        ComplianceMap { nx, ny, envelope_mm: [self.envelope_mm[0], self.envelope_mm[1]], values, min, max }
    }

    /// Estimated natural frequencies (Hz): gantry vertical (X-bridge + spindle mass), bare X/Y beam
    /// first bending. Reduced-order estimates (need tap-test for the true FRF).
    pub fn modes(&self) -> Vec<Mode> {
        let (ei_x, _, m_x) = self.gantry.x_bridge.section.ei_area_mass(self.gantry.x_bridge.e_mpa, self.gantry.x_bridge.rho_g_cm3);
        let (ei_y, _, m_y) = self.gantry.y_beams.section.ei_area_mass(self.gantry.y_beams.e_mpa, self.gantry.y_beams.rho_g_cm3);
        let lx = self.gantry.x_bridge.length_mm / 1000.0;
        let ly = self.gantry.y_beams.length_mm / 1000.0;
        let k_bridge = 48.0 * ei_x * 1e-6 / lx.powi(3); // N/m
        let f_gantry = (1.0 / std::f64::consts::TAU) * (k_bridge / self.spindle.mass_kg.max(0.1)).sqrt();
        let f_x = (std::f64::consts::PI / 2.0) * (ei_x * 1e-6 / (m_x * lx.powi(4))).sqrt();
        let f_y = (std::f64::consts::PI / 2.0) * (ei_y * 1e-6 / (m_y * ly.powi(4))).sqrt();
        vec![
            Mode { name: "gantry vertical (X-bridge + spindle)".into(), freq_hz: f_gantry, basis: "k=48EI/L³, spindle mass".into() },
            Mode { name: "X-bridge 1st bending (bare)".into(), freq_hz: f_x, basis: "π/2·sqrt(EI/ρA L⁴)".into() },
            Mode { name: "Y-beam 1st bending (bare)".into(), freq_hz: f_y, basis: "π/2·sqrt(EI/ρA L⁴)".into() },
        ]
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ComplianceMap {
    pub nx: usize, pub ny: usize, pub envelope_mm: [f64; 2],
    pub values: Vec<f64>, pub min: f64, pub max: f64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Mode { pub name: String, pub freq_hz: f64, pub basis: String }

/// Cutting tool model.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolModel {
    pub diameter_mm: f64,
    pub stickout_mm: f64,
    pub e_mpa: f64,
    #[serde(default = "two")]
    pub flutes: usize,
}
fn two() -> usize { 2 }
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
        ToolModel { diameter_mm: 2.0, stickout_mm: 10.0, e_mpa: 600_000.0, flutes: 2 }
    }
}

/// Cutting force parameters (specific cutting energy + engagement).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Cutting {
    pub kc_mpa: f64,
    pub ap_mm: f64, pub fz_mm: f64, // lateral engagement
    pub plunge_ap_mm: f64, pub plunge_fz_mm: f64, // plunge/helix engagement
}
impl Default for Cutting {
    /// The workbench default cutting params (Al 6061, light cut).
    fn default() -> Self {
        Cutting { kc_mpa: 900.0, ap_mm: 0.5, fz_mm: 0.03, plunge_ap_mm: 1.0, plunge_fz_mm: 0.04 }
    }
}

/// One compensated toolpath point.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CompPoint {
    pub x: f64, pub y: f64, pub z: f64,
    pub deflection_um: f64, // uncompensated error (true plant)
    pub residual_um: f64, // compensated error (model uncertainty)
    pub cutting: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CompStats {
    pub uncomp_rms_um: f64, pub uncomp_max_um: f64,
    pub comp_rms_um: f64, pub comp_max_um: f64,
    pub improvement_pct: f64,
    pub n_points: usize, pub n_cutting: usize,
}

/// The three nested compensation loops (status for the UI).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LoopStatus { pub precomp: String, pub thermal: String, pub capacitance: String }

/// Full compensation result for the workbench viz.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CompensationResult {
    pub compliance_map: ComplianceMap,
    pub modes: Vec<Mode>,
    pub points: Vec<CompPoint>,
    pub compensated_gcode: String,
    pub stats: CompStats,
    pub loops: LoopStatus,
    pub residual_floor_um: f64,
}

/// Parse G0/G1 moves (G90 absolute, mm) into (x,y,z,feed,is_cutting,dz).
fn parse_moves(text: &str) -> Vec<(f64, f64, f64, f64, bool, f64)> {
    let mut out = Vec::new();
    let (mut x, mut y, mut z, mut feed) = (0.0, 0.0, 0.0, 0.0);
    for raw in text.lines() {
        let line = raw.split(';').next().unwrap_or("").trim();
        if line.is_empty() { continue; }
        let mut g: Option<i32> = None;
        let (mut nx, mut ny, mut nz, mut nf) = (None, None, None, None);
        for tok in line.split_whitespace() {
            let mut c = tok.chars();
            let letter = c.next().unwrap_or(' ').to_ascii_uppercase();
            let v: f64 = c.as_str().parse().unwrap_or(f64::NAN);
            match letter {
                'G' => g = Some(v as i32),
                'X' => nx = Some(v), 'Y' => ny = Some(v), 'Z' => nz = Some(v), 'F' => nf = Some(v),
                _ => {}
            }
        }
        let g = match g { Some(g) => g, None => continue };
        if g != 0 && g != 1 { continue; }
        let pz = z;
        if let Some(v) = nx { x = v; }
        if let Some(v) = ny { y = v; }
        if let Some(v) = nz { z = v; }
        if let Some(v) = nf { feed = v; }
        out.push((x, y, z, feed, g == 1, z - pz));
    }
    out
}

/// Pre-compensate a toolpath against a machine plant + tool. Predicts deflection per point (force ×
/// position-dependent machine compliance + tool compliance), offsets the G-code Z by the inverse
/// prediction, and reports the residual against a calibration uncertainty (`model_error_frac`, e.g.
/// 0.15 = the compensation model mis-estimates deflection by 15%). Model-accuracy-limited simulation.
pub fn compensate(
    plant: &MachinePlant,
    tool: &ToolModel,
    cutting: &Cutting,
    gcode: &str,
    model_error_frac: f64,
    map_nx: usize,
    map_ny: usize,
) -> CompensationResult {
    let moves = parse_moves(gcode);
    let c_tool = tool.compliance_um_per_n();
    let mut points = Vec::with_capacity(moves.len());
    let mut comp_lines: Vec<String> = vec![
        "; PRE-COMPENSATED by fieldsmith Machine Twin (machine model + tool deflection).".into(),
        "; Model-accuracy-limited simulation; offset Z by -predicted deflection.".into(),
    ];
    let (mut u_sum, mut u_max, mut c_sum, mut c_max) = (0.0, 0.0_f64, 0.0, 0.0_f64);
    let (mut n, mut ncut) = (0usize, 0usize);
    let mut mi = 0;
    for raw in gcode.lines() {
        let line = raw.split(';').next().unwrap_or("").trim();
        let is_move = (line.starts_with("G0") || line.starts_with("G1"))
            && line.as_bytes().get(2).map(|b| *b == b' ' || *b == b'\t').unwrap_or(false);
        if is_move && mi < moves.len() {
            let (x, y, z, feed, is_cut, dz) = moves[mi];
            let force = if !is_cut { 0.0 }
                else if dz < -0.01 { cutting.kc_mpa * cutting.plunge_ap_mm * cutting.plunge_fz_mm * 1.5 }
                else { cutting.kc_mpa * cutting.ap_mm * cutting.fz_mm * 1.5 };
            let c_machine = plant.compliance_z_um_per_n(x, y);
            let defl = force * (c_machine + c_tool); // true deflection (µm)
            let pred = defl * (1.0 + model_error_frac); // model prediction
            let residual = defl - pred; // = -model_error_frac*defl
            points.push(CompPoint { x, y, z, deflection_um: defl, residual_um: residual, cutting: is_cut });
            if is_cut {
                u_sum += defl * defl; u_max = u_max.max(defl.abs());
                c_sum += residual * residual; c_max = c_max.max(residual.abs());
                ncut += 1;
            }
            n += 1;
            let z_comp = z - pred / 1000.0;
            let gstr = if is_cut { "G1" } else { "G0" };
            comp_lines.push(format!("{gstr} X{x:.3} Y{y:.3} Z{z_comp:.4} F{feed:.0}"));
            mi += 1;
        } else {
            comp_lines.push(raw.to_string());
        }
    }
    let u_rms = if ncut > 0 { (u_sum / ncut as f64).sqrt() } else { 0.0 };
    let c_rms = if ncut > 0 { (c_sum / ncut as f64).sqrt() } else { 0.0 };
    let improvement = if u_rms > 0.0 { (1.0 - c_rms / u_rms) * 100.0 } else { 0.0 };
    CompensationResult {
        compliance_map: plant.compliance_map(map_nx, map_ny),
        modes: plant.modes(),
        points,
        compensated_gcode: comp_lines.join("\n") + "\n",
        stats: CompStats { uncomp_rms_um: u_rms, uncomp_max_um: u_max, comp_rms_um: c_rms, comp_max_um: c_max, improvement_pct: improvement, n_points: n, n_cutting: ncut },
        loops: LoopStatus {
            precomp: "active (model-based G-code offset)".into(),
            thermal: "pending thermistors (Tier 4)".into(),
            capacitance: "pending probe (Tier 4)".into(),
        },
        // Duet microstep floor: 1605 lead 5 mm / 200 steps / 16 microsteps ≈ 1.56 µm.
        residual_floor_um: 1.56,
    }
}

/// Ian's as-built Duet gantry (the V80 spec) as a default MachinePlant instance.
pub fn duet_home_made() -> MachinePlant {
    MachinePlant {
        name: "Ian's home-made Duet gantry (as-built)".into(),
        envelope_mm: [600.0, 600.0, 100.0],
        gantry: Gantry {
            x_bridge: Beam { length_mm: 600.0, section: Section::HollowBox { outer: [40.0, 80.0], inner: [30.0, 70.0] }, e_mpa: 69_000.0, rho_g_cm3: 2.70, count: 1 },
            y_beams: Beam { length_mm: 700.0, section: Section::CompositeBox { outer: [100.0, 140.0], wall: 3.0, wall_e: 200_000.0, fill_e: 35_000.0, fill_rho: 2.30 }, e_mpa: 200_000.0, rho_g_cm3: 7.85, count: 2 },
            z_ram_stiffness_n_um: 60.0,
        },
        rails: Rails { stiffness_n_um: 150.0, blocks_in_path: 4 },
        screws: Screws { root_dia_mm: 13.5, length_mm: 700.0, e_mpa: 200_000.0 },
        spindle: Spindle { mass_kg: 6.0, power_kw: 3.0 },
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
        let tool = ToolModel { diameter_mm: 2.0, stickout_mm: 10.0, e_mpa: 600_000.0, flutes: 2 };
        let cutting = Cutting { kc_mpa: 900.0, ap_mm: 0.5, fz_mm: 0.03, plunge_ap_mm: 1.0, plunge_fz_mm: 0.04 };
        let gcode = "G21\nG90\nG0 X300 Y300 Z6 F2200\nG1 Z-1 F110\nG1 X350 Y300 Z-1 F420\nG1 X300 Y350 Z-1 F420\n";
        let r = compensate(&p, &tool, &cutting, gcode, 0.15, 11, 11);
        assert!(r.stats.uncomp_rms_um > 5.0, "uncompensated ~tens of um");
        assert!(r.stats.comp_rms_um < r.stats.uncomp_rms_um * 0.5, "compensation halves error");
        assert!(r.compensated_gcode.contains("PRE-COMPENSATED"));
        assert_eq!(r.modes.len(), 3);
    }
}