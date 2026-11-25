//! Unified 3D SDF & Graded-TPMS Cross-Section Extractor, 1D Axial/Radial Channel Operator, and
//! Aitken-Accelerated 3D-FEA <-> 1D Channel Fixed-Point Solver (`VISION.md §5.2 Pillar II`).
//!
//! 1. **Unified `section` / `fill_*` cross-section kernel** ([`extract_station_cross_section`]):
//!    Shared between declarative `.fsm` `system { section ... }` blocks and [`analyze_sdf_channel`]
//!    across planar (`x | y | z`, root-polished marching squares + 2D Euclidean skin/erode/keep
//!    inset) and axisymmetric radial (`r`, `A(r) = 2πr·b(r)`, `A_core(r) = 2πr·(b − 2·inset)`) axes,
//!    evaluating homogenised TPMS relative density `ρ_fill(s)`, porosity `φ(s)`, Darcy permeability
//!    `K(s)`, Forchheimer `β(s)`, interstitial hydraulic diameter `D_h(s)`, and wetted area density
//!    `a_wet(s)` from the calibrated minimal-surface sheet/network laws (`V74`).
//! 2. **1D steady thermo-hydraulic march** ([`analyze_sdf_channel`]):
//!    Marches open/core passages (`auto | interior_void | solid_core`, Darcy–Weisbach/Haaland +
//!    Bernoulli + laminar/Gnielinski Nusselt) and graded-TPMS porous passages (`porous_fill`,
//!    Darcy–Forchheimer + fin-weighted interstitial TPMS Nusselt) against uniform or station-varying
//!    wall temperature `T_wall(s)` and optional elastic wall deformation `δ_n(s)`.
//! 3. **Converged 3D-FEA <-> 1D fixed-point iteration** ([`solve_coupled_channel_3d_fixed_point`]):
//!    Reuses a single prepared 3D `P2Mesh` and 9-point Duffy hat-basis surface quadrature on the
//!    bound region `Γ_region`, iterating `1D channel march -> lerp(s, ...) Robin/Pressure BCs ->
//!    3D P2 steady conduction (+ optional thermo-elastic/pressure clearance feedback δ_n(s))` with
//!    Küttler–Wall vector Aitken Δ² relaxation until `max_s |T_wall^(k+1)(s) - T_wall^(k)(s)| <= tol`,
//!    auditing global 1D enthalpy gain `Q_1D` against the 3D P2 weak-form surface heat-flux integral
//!    `Q_3D`.

use crate::declarative_system::LockedSliceDomain;
use crate::porous_hx::{local_porous_props, tpms_cell_law, TpmsCellLaw};
use crate::{Facet, SetupError};
use fieldsmith_doc::spatial::{SpatialCoord, SpatialFn};
use fieldsmith_doc::{
    materials, ChannelCouplingSpec, Convection, Document, Fill, FillMode, Load, LoadKind,
};
use fieldsmith_field::expr::{self, Expr};
use fieldsmith_field::lattice::calibration;
use fieldsmith_mesh::slice::{polygon_signed_area, slice_field};
use fieldsmith_solve::{
    element_robin_spatial, solve, solve_conduction_spatial, thermal_load_multi, Material, P2Mesh,
    Problem, SolverOptions, ThermalRefData,
};
use serde::{Deserialize, Serialize};

fn is_zero_f64(v: &f64) -> bool {
    v.abs() <= 1e-18
}

/// Principal coordinate axis along which cross-sections are marched.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChannelAxis {
    X,
    Y,
    #[default]
    Z,
    /// Radial march about the z axis: stations are radii `r`, and the flow area at `r` is the
    /// annular passage `A(r) = 2πr·b(r)` from the meridional void/core height `b(r)` (axisymmetric).
    R,
}

impl ChannelAxis {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "x" => Ok(Self::X),
            "y" => Ok(Self::Y),
            "z" | "" => Ok(Self::Z),
            "r" => Ok(Self::R),
            other => Err(format!(
                "invalid channel axis '{other}' (expected x, y, z, or r)"
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::X => "x",
            Self::Y => "y",
            Self::Z => "z",
            Self::R => "r",
        }
    }

    pub fn spatial_coord(self) -> SpatialCoord {
        match self {
            Self::X => SpatialCoord::X,
            Self::Y => SpatialCoord::Y,
            Self::Z => SpatialCoord::Z,
            Self::R => SpatialCoord::R,
        }
    }

    #[inline]
    pub fn point_coord(self, p: [f64; 3]) -> f64 {
        match self {
            Self::X => p[0],
            Self::Y => p[1],
            Self::Z => p[2],
            Self::R => p[0].hypot(p[1]),
        }
    }
}

/// Which closed contours or homogenised interior regions in each slice represent the flow passage.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PassageMode {
    /// Prefer interior void loops (CW holes inside a solid housing/manifold/TPMS); fall back to
    /// solid outer loops if a slice has no enclosed holes (e.g. when `node_id` names a fluid core).
    #[default]
    #[serde(alias = "auto")]
    Auto,
    /// Measure only enclosed interior holes (`signed_area < 0`) inside the solid body.
    #[serde(alias = "interiorvoid", alias = "void", alias = "interior")]
    InteriorVoid,
    /// Measure positive solid cross-sections (`signed_area > 0`), e.g. an explicitly modelled fluid plug.
    #[serde(alias = "solidcore", alias = "solid", alias = "core")]
    SolidCore,
    /// Measure the skin/erode/keep-inset graded-TPMS porous core (`doc.fill`) inside the solid body,
    /// unified with declarative `section ... prop=fill_*` across planar (`x|y|z`) and radial (`r`) axes.
    #[serde(alias = "porousfill", alias = "porous", alias = "tpms", alias = "fill")]
    PorousFill,
}

impl PassageMode {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" | "" => Ok(Self::Auto),
            "void" | "interior" | "interior_void" | "interiorvoid" | "hole" => {
                Ok(Self::InteriorVoid)
            }
            "solid" | "core" | "solid_core" | "solidcore" => Ok(Self::SolidCore),
            "porous" | "porous_fill" | "porousfill" | "tpms" | "fill" => Ok(Self::PorousFill),
            other => Err(format!(
                "invalid passage mode '{other}' (expected auto, interior_void, solid_core, or porous_fill)"
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::InteriorVoid => "interior_void",
            Self::SolidCore => "solid_core",
            Self::PorousFill => "porous_fill",
        }
    }
}

/// Input specification for [`analyze_sdf_channel`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChannelFlowSpec {
    #[serde(default)]
    pub axis: ChannelAxis,
    #[serde(default)]
    pub passage_mode: PassageMode,
    /// Optional shape node id to slice directly instead of the full document boolean tree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    /// Number of axial stations along `[s_min, s_max]` (default 24, clamped to `4..=200`).
    #[serde(default = "default_stations")]
    pub stations: usize,
    /// Optional `[s_start, s_end]` axial bounds in mm (defaults to 2%–98% of body span along `axis`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span_mm: Option<[f64; 2]>,
    /// Transverse marching-squares grid spacing `h` in mm (default auto).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slice_h_mm: Option<f64>,
    /// Mass flow rate `ṁ` in kg/s.
    #[serde(default = "default_mass_flow")]
    pub mass_flow_kg_s: f64,
    /// Fluid density `ρ` in kg/m³ (default water: `997.0`).
    #[serde(default = "default_density")]
    pub density_kg_m3: f64,
    /// Dynamic viscosity `μ` in Pa·s (default water at 25 °C: `8.9e-4`).
    #[serde(default = "default_viscosity")]
    pub viscosity_pa_s: f64,
    /// Fluid thermal conductivity `k_f` in W/(m·K) (default water: `0.60`).
    #[serde(default = "default_conductivity")]
    pub conductivity_w_m_k: f64,
    /// Specific heat capacity `c_p` in J/(kg·K) (default water: `4182.0`).
    #[serde(default = "default_cp")]
    pub cp_j_kg_k: f64,
    /// Surface sand-grain roughness `ε` in mm (default `0.005` mm).
    #[serde(default = "default_roughness")]
    pub roughness_mm: f64,
    /// Static pressure at the first station `p_in` in MPa (default `0.5` MPa).
    #[serde(default = "default_inlet_p")]
    pub inlet_pressure_mpa: f64,
    /// Bulk fluid inlet temperature `T_in` in °C (default `20.0` °C).
    #[serde(default = "default_inlet_t")]
    pub inlet_temp_c: f64,
    /// Effective wall temperature `T_wall` in °C driving 1D enthalpy exchange (default `120.0` °C).
    #[serde(default = "default_wall_t")]
    pub wall_temp_c: f64,
}

fn default_stations() -> usize {
    24
}
fn default_mass_flow() -> f64 {
    0.05
}
fn default_density() -> f64 {
    997.0
}
fn default_viscosity() -> f64 {
    8.9e-4
}
fn default_conductivity() -> f64 {
    0.60
}
fn default_cp() -> f64 {
    4182.0
}
fn default_roughness() -> f64 {
    0.005
}
fn default_inlet_p() -> f64 {
    0.50
}
fn default_inlet_t() -> f64 {
    20.0
}
fn default_wall_t() -> f64 {
    120.0
}

impl Default for ChannelFlowSpec {
    fn default() -> Self {
        Self {
            axis: ChannelAxis::Z,
            passage_mode: PassageMode::Auto,
            node_id: None,
            stations: default_stations(),
            span_mm: None,
            slice_h_mm: None,
            mass_flow_kg_s: default_mass_flow(),
            density_kg_m3: default_density(),
            viscosity_pa_s: default_viscosity(),
            conductivity_w_m_k: default_conductivity(),
            cp_j_kg_k: default_cp(),
            roughness_mm: default_roughness(),
            inlet_pressure_mpa: default_inlet_p(),
            inlet_temp_c: default_inlet_t(),
            wall_temp_c: default_wall_t(),
        }
    }
}

impl ChannelFlowSpec {
    pub fn from_doc_spec(ch: &ChannelCouplingSpec) -> Result<Self, String> {
        Ok(Self {
            axis: ChannelAxis::parse(&ch.axis)?,
            passage_mode: PassageMode::parse(&ch.mode)?,
            node_id: ch.node_id.clone(),
            stations: ch.stations,
            span_mm: ch.span,
            slice_h_mm: ch.slice_h,
            mass_flow_kg_s: ch.mdot,
            density_kg_m3: ch.density,
            viscosity_pa_s: ch.viscosity,
            conductivity_w_m_k: ch.conductivity,
            cp_j_kg_k: ch.cp,
            roughness_mm: ch.roughness,
            inlet_pressure_mpa: ch.pin,
            inlet_temp_c: ch.tin,
            wall_temp_c: ch.twall,
        })
    }
}

/// Extracted geometry and solved 1D thermo-fluid state at one axial/radial coordinate `s`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChannelStation {
    pub s_mm: f64,
    pub passage_count: usize,
    pub area_mm2: f64,
    pub wetted_perimeter_mm: f64,
    pub hydraulic_diameter_mm: f64,
    pub velocity_m_s: f64,
    pub reynolds: f64,
    pub friction_factor: f64,
    pub nusselt: f64,
    /// Physical convective heat-transfer coefficient `h_conv` in W/(m²·K).
    pub h_conv_w_m2_k: f64,
    /// Normalized `.fsm` `convection h=` parameter `(h_conv / k_solid) * 1e-3` (1/mm).
    pub h_fsm_per_mm: f64,
    pub static_pressure_mpa: f64,
    pub bulk_temp_c: f64,
    /// Local wall temperature `T_wall(s)` in °C driving enthalpy exchange at this station.
    pub wall_temp_c: f64,
    /// Solved 3D thermo-elastic / pressure normal wall displacement `δ_n(s)` in mm (`0.0` if uncoupled).
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub normal_disp_mm: f64,
    /// Graded TPMS solid relative density `ρ_fill(s)` on `porous_fill` stations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill_rho: Option<f64>,
    /// Fluid void porosity `φ(s) = 1 − ρ_fill(s)` on `porous_fill` stations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub porosity: Option<f64>,
    /// Homogenised Darcy permeability `K(s)` in mm² on `porous_fill` stations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permeability_mm2: Option<f64>,
    /// Forchheimer inertial drag coefficient `β(s)` in 1/mm on `porous_fill` stations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forchheimer_beta_per_mm: Option<f64>,
    /// Interstitial wetted surface area density `a_wet(s)` in 1/mm on `porous_fill` stations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wetted_area_per_mm: Option<f64>,
}

/// Complete 1D SDF / porous-TPMS channel profile summary + station table.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChannelProfileReport {
    pub axis: ChannelAxis,
    #[serde(default)]
    pub passage_mode: PassageMode,
    pub slice_h_mm: f64,
    pub length_mm: f64,
    pub min_area_mm2: f64,
    pub max_area_mm2: f64,
    pub mean_hydraulic_diameter_mm: f64,
    pub viscous_pressure_drop_mpa: f64,
    pub outlet_pressure_mpa: f64,
    pub outlet_temp_c: f64,
    pub mean_h_conv_w_m2_k: f64,
    pub mean_h_fsm_per_mm: f64,
    pub mean_pressure_mpa: f64,
    pub mean_bulk_temp_c: f64,
    pub total_heat_transfer_w: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mean_fill_rho: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mean_porosity: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mean_permeability_mm2: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mean_wetted_area_per_mm: Option<f64>,
    pub stations: Vec<ChannelStation>,
}

/// One Picard / Aitken Δ² iteration record of the 3D-FEA <-> 1D channel fixed-point solver.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChannelFixedPointIter {
    pub iter: usize,
    pub max_wall_delta_c: f64,
    pub rms_wall_delta_c: f64,
    pub aitken_omega: f64,
    pub q_1d_w: f64,
    pub q_3d_w: f64,
    pub outlet_temp_c: f64,
    pub pressure_drop_kpa: f64,
    pub max_normal_disp_um: f64,
}

/// Converged 3D-FEA-state <-> 1D channel fixed-point coupling summary attached to [`crate::Analysis`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CoupledChannelResult {
    pub region: String,
    pub thermal_case: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pressure_case: Option<String>,
    pub fixed_point: bool,
    pub compliance_feedback: bool,
    pub converged: bool,
    pub iterations: usize,
    pub tol_c: f64,
    pub final_wall_residual_c: f64,
    pub q_1d_w: f64,
    pub q_3d_w: f64,
    pub energy_balance_rel_err: f64,
    pub initial_wall_max_c: f64,
    pub converged_wall_max_c: f64,
    pub converged_wall_mean_c: f64,
    pub max_clearance_change_um: f64,
    pub residual_history: Vec<ChannelFixedPointIter>,
    pub profile: ChannelProfileReport,
    #[serde(skip)]
    pub bound_convection: Option<Convection>,
    #[serde(skip)]
    pub bound_pressure_load: Option<Load>,
}

impl CoupledChannelResult {
    /// Apply the converged spatial `Convection` and optional `Pressure` BCs onto `doc`.
    pub fn apply_bound_bcs(&self, doc: &mut Document) {
        if let Some(ref conv) = self.bound_convection {
            if let Some(existing) = doc
                .convections
                .iter_mut()
                .find(|c| c.id == conv.id || (c.region == conv.region && c.case == conv.case))
            {
                *existing = conv.clone();
            } else {
                doc.convections.push(conv.clone());
            }
        }
        if let Some(ref load) = self.bound_pressure_load {
            if let Some(existing) = doc.loads.iter_mut().find(|l| l.id == load.id) {
                *existing = load.clone();
            } else {
                doc.loads.push(load.clone());
            }
        }
    }
}

pub(crate) fn polygon_perimeter(poly: &[[f64; 2]]) -> f64 {
    let n = poly.len();
    if n < 2 {
        return 0.0;
    }
    let mut sum = 0.0;
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        sum += (dx * dx + dy * dy).sqrt();
    }
    sum
}

#[inline]
pub(crate) fn smooth_max(a: f64, b: f64, eps: f64) -> f64 {
    let d = a - b;
    0.5 * (a + b + (d * d + eps * eps).sqrt())
}

#[inline]
pub(crate) fn min_dist_to_polygons_2d(pt: [f64; 2], polys: &[Vec<[f64; 2]>]) -> f64 {
    let mut best_sq = f64::INFINITY;
    for poly in polys {
        let n = poly.len();
        if n < 2 {
            continue;
        }
        for k in 0..n {
            let a = poly[k];
            let b = poly[(k + 1) % n];
            let abx = b[0] - a[0];
            let aby = b[1] - a[1];
            let len_sq = abx * abx + aby * aby;
            let t = if len_sq > 1e-24 {
                (((pt[0] - a[0]) * abx + (pt[1] - a[1]) * aby) / len_sq).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let dx = pt[0] - (a[0] + t * abx);
            let dy = pt[1] - (a[1] + t * aby);
            let d2 = dx * dx + dy * dy;
            if d2 < best_sq {
                best_sq = d2;
            }
        }
    }
    best_sq.sqrt()
}

/// Unified station cross-section & graded-TPMS porous core properties extracted at one station `s`.
#[derive(Clone, Debug)]
pub(crate) struct StationCrossSection {
    pub s_raw: f64,
    pub void_area: f64,
    pub void_perim: f64,
    pub void_count: usize,
    pub outer_area: f64,
    pub outer_perim: f64,
    pub outer_count: usize,
    pub solid_net_area: f64,
    pub solid_net_perim: f64,
    pub core_area_mm2: f64,
    pub fill_rho: f64,
    pub fill_porosity: f64,
    pub fill_cell_mm: f64,
    pub fill_dh_mm: f64,
    pub fill_perm_mm2: f64,
    pub fill_beta_per_mm: f64,
    pub fill_awet_per_mm: f64,
    pub fill_law: Option<TpmsCellLaw>,
}

/// Shared 2D planar / radial cross-section + graded-TPMS `fill_*` station kernel used by both
/// `declarative_system::extract_system_section_grid` and [`analyze_sdf_channel`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn extract_station_cross_section(
    compiled_target: &Expr,
    keep_expr: &Expr,
    has_keep: bool,
    fill_spec: Option<&Fill>,
    dom: &LockedSliceDomain,
    s_span_lo: f64,
    s_span_hi: f64,
    s_raw: f64,
    needs_fill_core: bool,
) -> StationCrossSection {
    let map_pt = |uvs: [f64; 3]| -> [f64; 3] {
        let mut world = [0.0; 3];
        world[dom.u_ax] = uvs[0];
        world[dom.v_ax] = uvs[1];
        world[dom.s_ax] = uvs[2];
        world
    };
    let s_eff = if dom.s_cap_hi - dom.s_cap_lo > 2.0 * dom.cap_inset {
        s_raw.clamp(dom.s_cap_lo + dom.cap_inset, dom.s_cap_hi - dom.cap_inset)
    } else {
        0.5 * (dom.s_cap_lo + dom.s_cap_hi)
    };
    let layer = if dom.radial {
        None
    } else {
        Some(slice_field(
            |uvs| expr::eval(compiled_target, map_pt(uvs)).v,
            dom.lo_perm,
            dom.hi_perm,
            s_eff,
            dom.slice_h,
        ))
    };
    let (
        void_area,
        void_perim,
        void_count,
        outer_area,
        outer_perim,
        outer_count,
        solid_net_area,
        solid_net_perim,
    ) = if dom.radial {
        let (va, vp, vc, oa, op, oc) = radial_passage_areas(
            |p| expr::eval(compiled_target, p).v,
            s_eff,
            dom.radial_z_lo,
            dom.radial_z_hi,
            dom.slice_h,
        );
        (va, vp, vc, oa, op, oc, oa, op)
    } else {
        let layer = layer.as_ref().unwrap();
        let mut void_area = 0.0f64;
        let mut void_perim = 0.0f64;
        let mut void_count = 0usize;
        let mut outer_area = 0.0f64;
        let mut outer_perim = 0.0f64;
        let mut outer_count = 0usize;
        for poly in &layer.polygons {
            let sa = polygon_signed_area(poly);
            let per = polygon_perimeter(poly);
            if sa < -1e-9 {
                void_area += -sa;
                void_perim += per;
                void_count += 1;
            } else if sa > 1e-9 {
                outer_area += sa;
                outer_perim += per;
                outer_count += 1;
            }
        }
        let solid_net_area = (outer_area - void_area).max(0.0);
        let solid_net_perim = outer_perim + void_perim;
        (
            void_area,
            void_perim,
            void_count,
            outer_area,
            outer_perim,
            outer_count,
            solid_net_area,
            solid_net_perim,
        )
    };

    let (
        core_area_mm2,
        fill_rho,
        fill_porosity,
        fill_cell_mm,
        fill_dh_mm,
        fill_perm_mm2,
        fill_beta_per_mm,
        fill_awet_per_mm,
        fill_law,
    ) = if needs_fill_core {
        if let Some(fs) = fill_spec {
            let t_grade = if (s_span_hi - s_span_lo).abs() > 1e-9 {
                ((s_raw - s_span_lo) / (s_span_hi - s_span_lo)).clamp(0.0, 1.0)
            } else {
                0.5
            };
            let g_curved = t_grade.powf(fs.curve.max(1e-3));
            let sk = fs.skin + g_curved * (fs.skin_max.unwrap_or(fs.skin) - fs.skin);
            let erode = fs.erode.unwrap_or(0.0).max(0.0) * (1.0 - g_curved);
            let inset = sk + erode;
            let core_area = if dom.radial {
                let circ = 2.0 * std::f64::consts::PI * s_eff.max(0.0);
                let void_h = if circ > 1e-9 { void_area / circ } else { 0.0 };
                circ * (void_h - 2.0 * inset).max(0.0)
            } else {
                let layer = layer.as_ref().expect("fill core requires a planar section");
                if solid_net_area <= 1e-12 || layer.polygons.is_empty() {
                    0.0
                } else if inset.abs() <= 1e-12 && !has_keep {
                    solid_net_area
                } else {
                    let band_hi = 2.0 * dom.slice_h;
                    let core_layer = slice_field(
                        |uvs| {
                            let p = map_pt(uvs);
                            let d3 = expr::eval(compiled_target, p).v;
                            let d_in = if d3 >= band_hi {
                                d3 + inset
                            } else {
                                let sgn = if d3 < 0.0 { -1.0 } else { 1.0 };
                                sgn * min_dist_to_polygons_2d([uvs[0], uvs[1]], &layer.polygons)
                                    + inset
                            };
                            if has_keep {
                                d_in.max(-expr::eval(keep_expr, p).v)
                            } else {
                                d_in
                            }
                        },
                        dom.lo_perm,
                        dom.hi_perm,
                        s_eff,
                        dom.slice_h,
                    );
                    core_layer.area().max(0.0)
                }
            };

            let a_mm = (fs.cell + g_curved * (fs.cell_min.unwrap_or(fs.cell) - fs.cell)).max(1e-3);
            let rho_target = fs.rho_min + g_curved * (fs.rho_max - fs.rho_min);
            let cal_lo = calibration(fs.family, fs.mode);
            let law_lo = tpms_cell_law(fs.family);
            let w0_raw = cal_lo.param_for(rho_target, a_mm);
            let w0 = if fs.mode == FillMode::Sheet {
                smooth_max(w0_raw, fs.min_wall, 1e-4)
            } else {
                w0_raw
            };
            let (rho_rev, law, w_eff) = if let Some(mf) = fs.morph.filter(|&m| m != fs.family) {
                let cal_hi = calibration(mf, fs.mode);
                let law_hi = tpms_cell_law(mf);
                let w1_raw = cal_hi.param_for(rho_target, a_mm);
                let w1 = if fs.mode == FillMode::Sheet {
                    smooth_max(w1_raw, fs.min_wall, 1e-4)
                } else {
                    w1_raw
                };
                let r0 = cal_lo.rho_for(w0, a_mm);
                let r1 = cal_hi.rho_for(w1, a_mm);
                (
                    (1.0 - g_curved) * r0 + g_curved * r1,
                    law_lo.lerp(law_hi, g_curved),
                    (1.0 - g_curved) * w0 + g_curved * w1,
                )
            } else {
                (cal_lo.rho_for(w0, a_mm), law_lo, w0)
            };
            let props = local_porous_props(law, fs.mode, rho_rev, a_mm, w_eff);
            if core_area > 1e-9 {
                (
                    core_area,
                    1.0 - props.porosity,
                    props.porosity,
                    a_mm,
                    props.hydraulic_diam_m * 1e3,
                    props.permeability_m2 * 1e6,
                    props.beta_per_m * 1e-3,
                    props.wetted_area_per_m * 1e-3,
                    Some(props.law),
                )
            } else {
                (
                    0.0,
                    if solid_net_area > 1e-9 { 1.0 } else { 0.0 },
                    0.0,
                    a_mm,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    Some(props.law),
                )
            }
        } else {
            (
                0.0,
                if solid_net_area > 1e-9 { 1.0 } else { 0.0 },
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
                None,
            )
        }
    } else {
        let a_mm = fill_spec
            .map(|fs| {
                let t_grade = if (s_span_hi - s_span_lo).abs() > 1e-9 {
                    ((s_raw - s_span_lo) / (s_span_hi - s_span_lo)).clamp(0.0, 1.0)
                } else {
                    0.5
                };
                let g_curved = t_grade.powf(fs.curve.max(1e-3));
                (fs.cell + g_curved * (fs.cell_min.unwrap_or(fs.cell) - fs.cell)).max(1e-3)
            })
            .unwrap_or(0.0);
        (0.0, 0.0, 0.0, a_mm, 0.0, 0.0, 0.0, 0.0, None)
    };

    StationCrossSection {
        s_raw,
        void_area,
        void_perim,
        void_count,
        outer_area,
        outer_perim,
        outer_count,
        solid_net_area,
        solid_net_perim,
        core_area_mm2,
        fill_rho,
        fill_porosity,
        fill_cell_mm,
        fill_dh_mm,
        fill_perm_mm2,
        fill_beta_per_mm,
        fill_awet_per_mm,
        fill_law,
    }
}

/// Haaland explicit Darcy–Weisbach friction factor with smooth laminar-to-turbulent blend.
fn darcy_friction_factor(re: f64, rel_roughness: f64) -> f64 {
    if re <= 1e-6 {
        return 0.0;
    }
    let f_lam = 64.0 / re.max(1.0);
    if re <= 2100.0 {
        return f_lam;
    }
    let re_turb = re.max(2300.0);
    let term = (rel_roughness / 3.7).powf(1.11) + 6.9 / re_turb;
    let inv_sqrt_f = -1.8 * term.max(1e-16).log10();
    let f_turb = (1.0 / inv_sqrt_f.max(1e-6)).powi(2);
    if re < 3500.0 {
        let w = ((re - 2100.0) / 1400.0).clamp(0.0, 1.0);
        (1.0 - w) * f_lam + w * f_turb
    } else {
        f_turb
    }
}

/// Internal pipe/duct Nusselt number (3.66 laminar constant-wall-T, Gnielinski turbulent).
fn internal_nusselt(re: f64, pr: f64, f_darcy: f64) -> f64 {
    let nu_lam = 3.66;
    if re <= 2300.0 {
        return nu_lam;
    }
    let f8 = 0.125 * f_darcy;
    let denom = 1.0 + 12.7 * f8.sqrt() * (pr.max(1e-4).powf(2.0 / 3.0) - 1.0);
    let nu_gn = (f8 * (re - 1000.0) * pr) / denom.max(1e-6);
    if re < 3500.0 {
        let w = ((re - 2300.0) / 1200.0).clamp(0.0, 1.0);
        (1.0 - w) * nu_lam + w * nu_gn.max(nu_lam)
    } else {
        nu_gn.max(nu_lam)
    }
}

/// Radial (axisymmetric) passage areas at radius `r` about the z axis.
pub(crate) fn radial_passage_areas(
    f: impl Fn([f64; 3]) -> f64,
    r: f64,
    z_lo: f64,
    z_hi: f64,
    dz: f64,
) -> (f64, f64, usize, f64, f64, usize) {
    let dz = dz.max(1e-4);
    let z_lo = z_lo - dz;
    let z_hi = z_hi + dz;
    let span = (z_hi - z_lo).max(1e-6);
    let n = (span / dz).ceil().max(2.0) as usize;
    let hz = span / n as f64;
    let circ = 2.0 * std::f64::consts::PI * r.max(0.0);
    let val = |z: f64| f([r, 0.0, z]);
    let mut void_h = 0.0f64;
    let mut solid_h = 0.0f64;
    let mut void_n = 0usize;
    let mut solid_n = 0usize;
    let mut prev_z = z_lo;
    let mut prev_v = val(z_lo);
    let mut prev_neg = prev_v < 0.0;
    let mut last_cross = z_lo;
    for j in 1..=n {
        let z = z_lo + j as f64 * hz;
        let v = val(z);
        let neg = v < 0.0;
        if neg != prev_neg {
            let (mut a, mut b, mut fa) = (prev_z, z, prev_v);
            for _ in 0..48 {
                let m = 0.5 * (a + b);
                let fm = val(m);
                if (fm < 0.0) == (fa < 0.0) {
                    a = m;
                    fa = fm;
                } else {
                    b = m;
                }
            }
            let zc = 0.5 * (a + b);
            let seg = (zc - last_cross).max(0.0);
            if prev_neg {
                void_h += seg;
                void_n += 1;
            } else {
                solid_h += seg;
                solid_n += 1;
            }
            last_cross = zc;
            prev_neg = neg;
        }
        prev_z = z;
        prev_v = v;
    }
    let seg = (z_hi - last_cross).max(0.0);
    if prev_neg {
        void_h += seg;
        void_n += 1;
    } else {
        solid_h += seg;
        solid_n += 1;
    }
    (
        circ * void_h,
        2.0 * circ * void_n as f64,
        void_n,
        circ * solid_h,
        2.0 * circ * solid_n as f64,
        solid_n,
    )
}

#[derive(Clone, Debug)]
struct ExtractedChannelGeom {
    slice_h_mm: f64,
    solid_k_w_m_k: f64,
    /// True when the fluid occupies an exterior/void bore (`f > 0`) so outward solid normal `n_solid`
    /// points INTO the fluid (`ΔA = -P · δ_n`); false when fluid flows inside the solid/lattice (`ΔA = +P · δ_n`).
    fluid_is_exterior_void: bool,
    rows: Vec<StationCrossSection>,
}

fn extract_channel_geometry(
    doc: &Document,
    spec: &ChannelFlowSpec,
    use_cap_inset_on_span: bool,
) -> Result<ExtractedChannelGeom, String> {
    if !spec.mass_flow_kg_s.is_finite() || spec.mass_flow_kg_s < 0.0 {
        return Err("mass_flow_kg_s must be finite and >= 0".into());
    }
    if !spec.density_kg_m3.is_finite() || spec.density_kg_m3 <= 0.0 {
        return Err("density_kg_m3 must be finite and > 0".into());
    }
    if !spec.viscosity_pa_s.is_finite() || spec.viscosity_pa_s <= 0.0 {
        return Err("viscosity_pa_s must be finite and > 0".into());
    }
    if !spec.conductivity_w_m_k.is_finite() || spec.conductivity_w_m_k <= 0.0 {
        return Err("conductivity_w_m_k must be finite and > 0".into());
    }
    if !spec.cp_j_kg_k.is_finite() || spec.cp_j_kg_k <= 0.0 {
        return Err("cp_j_kg_k must be finite and > 0".into());
    }
    let is_porous = spec.passage_mode == PassageMode::PorousFill;
    if is_porous && doc.fill.is_none() {
        return Err("passage_mode=porous_fill requires a `fill` statement in the document".into());
    }

    let compiled = if let Some(ref nid) = spec.node_id {
        if is_porous {
            expr::placed_shape(doc, nid)
                .ok_or_else(|| format!("channel node_id '{nid}' not found in document"))?
        } else {
            let node = doc
                .find(nid)
                .ok_or_else(|| format!("channel node_id '{nid}' not found in document"))?;
            expr::compile_node(doc, node)
        }
    } else {
        expr::compile_body(doc)
    };
    let b = expr::bounds(&compiled);
    if b.is_empty() {
        return Err("cannot extract channel profile: compiled SDF bounds are empty".into());
    }

    let is_radial = spec.axis == ChannelAxis::R;
    let (u_ax, v_ax, s_ax) = match spec.axis {
        ChannelAxis::X => (1usize, 2usize, 0usize),
        ChannelAxis::Y => (2usize, 0usize, 1usize),
        ChannelAxis::Z | ChannelAxis::R => (0usize, 1usize, 2usize),
    };
    let r_max = (b.hi[0].max(-b.lo[0]).powi(2) + b.hi[1].max(-b.lo[1]).powi(2)).sqrt();
    let span_u = (b.hi[u_ax] - b.lo[u_ax]).max(1e-3);
    let span_v = (b.hi[v_ax] - b.lo[v_ax]).max(1e-3);
    let max_tv = span_u.max(span_v);

    let slice_h = if is_porous {
        if let Some(h_explicit) = spec.slice_h_mm {
            h_explicit.max(1e-3)
        } else if is_radial {
            let z_span = (b.hi[2] - b.lo[2]).max(1e-3);
            let h_auto = (z_span / 120.0).clamp(0.02, 1.0);
            2.0f64.powf(h_auto.log2().floor()).max(1e-3)
        } else {
            let h_auto = (max_tv / 120.0).clamp(0.02, 1.0);
            2.0f64.powf(h_auto.log2().floor()).max(1e-3)
        }
    } else {
        spec.slice_h_mm
            .unwrap_or_else(|| {
                if is_radial {
                    ((b.hi[2] - b.lo[2]) / 72.0).clamp(0.05, 2.0)
                } else {
                    (max_tv / 72.0).clamp(0.05, 2.0)
                }
            })
            .max(1e-3)
    };

    let (s0, s1) = if let Some([a, c]) = spec.span_mm {
        if !(a.is_finite() && c.is_finite() && c > a) {
            return Err("span_mm must satisfy s_end > s_start".into());
        }
        (a, c)
    } else if is_radial {
        if r_max <= 1e-6 {
            return Err("model has zero radial extent about the z axis".into());
        }
        (0.02 * r_max, 0.98 * r_max)
    } else {
        let full = b.hi[s_ax] - b.lo[s_ax];
        if full <= 1e-6 {
            return Err("model has zero extent along the requested channel axis".into());
        }
        (b.lo[s_ax] + 0.02 * full, b.hi[s_ax] - 0.02 * full)
    };

    let dom = if is_radial {
        let s_full = r_max.max(1e-6);
        let cap_inset = if is_porous || use_cap_inset_on_span {
            (1e-4 * s_full).clamp(1e-5, 0.05)
        } else {
            0.0
        };
        LockedSliceDomain {
            u_ax: 0,
            v_ax: 1,
            s_ax: 0,
            lo_perm: [0.0, 0.0, b.lo[2]],
            hi_perm: [r_max, 0.0, b.hi[2]],
            slice_h,
            s_cap_lo: 0.0,
            s_cap_hi: r_max,
            cap_inset,
            radial: true,
            radial_z_lo: b.lo[2],
            radial_z_hi: b.hi[2],
        }
    } else if is_porous {
        let pad = 0.25 * max_tv + 4.0 * slice_h;
        let u0 = ((b.lo[u_ax] - pad) / slice_h).floor() * slice_h;
        let u1 = ((b.hi[u_ax] + pad) / slice_h).ceil() * slice_h;
        let v0 = ((b.lo[v_ax] - pad) / slice_h).floor() * slice_h;
        let v1 = ((b.hi[v_ax] + pad) / slice_h).ceil() * slice_h;
        let s_cap_lo = b.lo[s_ax];
        let s_cap_hi = b.hi[s_ax];
        let s_full = (s_cap_hi - s_cap_lo).max(1e-6);
        let cap_inset = (1e-4 * s_full).clamp(1e-5, 0.05);
        LockedSliceDomain {
            u_ax,
            v_ax,
            s_ax,
            lo_perm: [u0, v0, s_cap_lo - slice_h],
            hi_perm: [u1, v1, s_cap_hi + slice_h],
            slice_h,
            s_cap_lo,
            s_cap_hi,
            cap_inset,
            radial: false,
            radial_z_lo: 0.0,
            radial_z_hi: 0.0,
        }
    } else {
        let s_cap_lo = b.lo[s_ax];
        let s_cap_hi = b.hi[s_ax];
        let s_full = (s_cap_hi - s_cap_lo).max(1e-6);
        let cap_inset = if use_cap_inset_on_span {
            (1e-4 * s_full).clamp(1e-5, 0.05)
        } else {
            0.0
        };
        LockedSliceDomain {
            u_ax,
            v_ax,
            s_ax,
            lo_perm: [b.lo[u_ax], b.lo[v_ax], b.lo[s_ax]],
            hi_perm: [b.hi[u_ax], b.hi[v_ax], b.hi[s_ax]],
            slice_h,
            s_cap_lo,
            s_cap_hi,
            cap_inset,
            radial: false,
            radial_z_lo: 0.0,
            radial_z_hi: 0.0,
        }
    };

    let keep_expr = if is_porous {
        if let Some(ref fs) = doc.fill {
            crate::fill::keep_zones(doc, fs).map_err(|e| e.0)?
        } else {
            Expr::Empty
        }
    } else {
        Expr::Empty
    };
    let has_keep = !matches!(keep_expr, Expr::Empty);

    let n_stations = spec.stations.clamp(4, 200);
    let solid_k_w_m_k = materials::find(doc, &doc.material)
        .and_then(|m| m.k)
        .unwrap_or(150.0)
        .max(1e-6);

    let mut rows = Vec::with_capacity(n_stations);
    let mut void_votes = 0usize;
    for k in 0..n_stations {
        let frac = k as f64 / (n_stations - 1) as f64;
        let s = s0 + frac * (s1 - s0);
        let xs = extract_station_cross_section(
            &compiled,
            &keep_expr,
            has_keep,
            doc.fill.as_ref(),
            &dom,
            s0,
            s1,
            s,
            is_porous,
        );
        let valid = match spec.passage_mode {
            PassageMode::PorousFill => xs.core_area_mm2 > 1e-6 && xs.fill_dh_mm > 1e-6,
            PassageMode::InteriorVoid => xs.void_area > 1e-6 && xs.void_perim > 1e-6,
            PassageMode::SolidCore => xs.outer_area > 1e-6 && xs.outer_perim > 1e-6,
            PassageMode::Auto => {
                let use_void = if is_radial {
                    xs.void_count > 0
                } else {
                    spec.node_id.is_none() && xs.void_count > 0
                };
                if use_void {
                    void_votes += 1;
                    xs.void_area > 1e-6 && xs.void_perim > 1e-6
                } else {
                    xs.outer_area > 1e-6 && xs.outer_perim > 1e-6
                }
            }
        };
        if valid {
            rows.push(xs);
        }
    }

    if rows.len() < 2 {
        return Err(
            "fewer than 2 valid flow cross-sections found along axis (check axis, passage_mode, or fill skin)"
                .into(),
        );
    }

    let fluid_is_exterior_void = match spec.passage_mode {
        PassageMode::InteriorVoid => !is_radial,
        PassageMode::SolidCore | PassageMode::PorousFill => false,
        PassageMode::Auto => !is_radial && void_votes * 2 >= rows.len(),
    };

    Ok(ExtractedChannelGeom {
        slice_h_mm: slice_h,
        solid_k_w_m_k,
        fluid_is_exterior_void,
        rows,
    })
}

fn march_channel_from_geometry(
    geom: &ExtractedChannelGeom,
    spec: &ChannelFlowSpec,
    wall_temps_c: Option<&[f64]>,
    normal_disps_mm: Option<&[f64]>,
    deform_perimeters_mm: Option<&[f64]>,
) -> ChannelProfileReport {
    let is_porous = spec.passage_mode == PassageMode::PorousFill;
    let is_radial = spec.axis == ChannelAxis::R;
    let pr = spec.cp_j_kg_k * spec.viscosity_pa_s / spec.conductivity_w_m_k;

    let n_rows = geom.rows.len();
    let mut stations = Vec::with_capacity(n_rows);
    let mut p_visc_loss_pa = 0.0f64;
    let mut prev_dp_ds_pa_m = 0.0f64;
    let mut t_bulk = spec.inlet_temp_c;
    let mut u_inlet_m_s = 0.0f64;

    let wall_sign = if geom.fluid_is_exterior_void {
        -1.0
    } else {
        1.0
    };

    for (idx, xs) in geom.rows.iter().enumerate() {
        let s_mm = xs.s_raw;
        let t_wall = wall_temps_c
            .and_then(|w| w.get(idx).copied())
            .unwrap_or(spec.wall_temp_c);
        let disp_mm = normal_disps_mm
            .and_then(|u| u.get(idx).copied())
            .unwrap_or(0.0);

        if is_porous {
            let p_macro_mm = deform_perimeters_mm
                .and_then(|p| p.get(idx).copied())
                .unwrap_or_else(|| {
                    if is_radial {
                        (2.0 * std::f64::consts::PI * s_mm.max(0.0)).max(1e-3)
                    } else if xs.void_perim > 1e-6 {
                        xs.void_perim
                    } else {
                        (0.5 * xs.outer_perim).max(1e-3)
                    }
                });
            let area0 = xs.core_area_mm2;
            let area_mm2 = (area0 + wall_sign * p_macro_mm * disp_mm).max(0.1 * area0);
            let scale_a = area_mm2 / area0.max(1e-12);
            let area_m2 = area_mm2 * 1e-6;
            let dh_mm = xs.fill_dh_mm * scale_a.sqrt();
            let dh_m = dh_mm * 1e-3;
            let u_d = spec.mass_flow_kg_s / (spec.density_kg_m3 * area_m2.max(1e-18));
            if idx == 0 {
                u_inlet_m_s = u_d;
            }
            let re_h = spec.density_kg_m3 * u_d * dh_m / spec.viscosity_pa_s;
            let k_m2 = (xs.fill_perm_mm2 * scale_a * 1e-6).max(1e-24);
            let beta_m = xs.fill_beta_per_mm * 1e3 / scale_a.sqrt().max(0.2);
            let dp_ds_pa_m =
                (spec.viscosity_pa_s / k_m2) * u_d + beta_m * spec.density_kg_m3 * u_d * u_d;
            let dyn_q = 0.5 * spec.density_kg_m3 * u_d * u_d;
            let f_eq = if dyn_q > 1e-18 {
                dp_ds_pa_m * dh_m / dyn_q
            } else {
                0.0
            };

            let law = xs
                .fill_law
                .unwrap_or_else(|| tpms_cell_law(fieldsmith_doc::Family::Gyroid));
            let nu_p = law.nu_0 + law.c_nu * re_h.max(0.0).powf(0.65) * pr.max(1e-6).cbrt();
            let h_int = nu_p * spec.conductivity_w_m_k / dh_m.max(1e-9);
            let p_int_mm = area_mm2 * xs.fill_awet_per_mm;
            let perim_m = p_int_mm * 1e-3;

            let l_fin_m = (area_mm2 / p_macro_mm.max(1e-3)) * 1e-3;
            let k_lat = (0.5 * xs.fill_rho).max(0.02) * geom.solid_k_w_m_k;
            let m_l =
                ((h_int * (xs.fill_awet_per_mm * 1e3) / k_lat.max(1e-6)).max(0.0)).sqrt() * l_fin_m;
            let eta_fin = if m_l > 1e-6 { m_l.tanh() / m_l } else { 1.0 };
            let h_conv = eta_fin * h_int;
            let h_fsm = (h_conv / geom.solid_k_w_m_k) * 1e-3;

            if idx > 0 {
                let ds_m = (s_mm - geom.rows[idx - 1].s_raw) * 1e-3;
                p_visc_loss_pa += 0.5 * (prev_dp_ds_pa_m + dp_ds_pa_m) * ds_m;
                if spec.mass_flow_kg_s > 1e-12 {
                    let prev: &ChannelStation = &stations[idx - 1];
                    let h_mid = 0.5 * (prev.h_conv_w_m2_k + h_conv);
                    let perim_mid_m = 0.5 * (prev.wetted_perimeter_mm * 1e-3 + perim_m);
                    let t_w_mid = 0.5 * (prev.wall_temp_c + t_wall);
                    let ntu_step =
                        (h_mid * perim_mid_m * ds_m) / (spec.mass_flow_kg_s * spec.cp_j_kg_k);
                    t_bulk = t_w_mid + (t_bulk - t_w_mid) * (-ntu_step).exp();
                }
            }
            prev_dp_ds_pa_m = dp_ds_pa_m;
            let p_static_mpa = spec.inlet_pressure_mpa - p_visc_loss_pa * 1e-6;

            stations.push(ChannelStation {
                s_mm,
                passage_count: 1,
                area_mm2,
                wetted_perimeter_mm: p_int_mm,
                hydraulic_diameter_mm: dh_mm,
                velocity_m_s: u_d,
                reynolds: re_h,
                friction_factor: f_eq,
                nusselt: nu_p,
                h_conv_w_m2_k: h_conv,
                h_fsm_per_mm: h_fsm,
                static_pressure_mpa: p_static_mpa,
                bulk_temp_c: t_bulk,
                wall_temp_c: t_wall,
                normal_disp_mm: disp_mm,
                fill_rho: Some(xs.fill_rho),
                porosity: Some(xs.fill_porosity),
                permeability_mm2: Some(xs.fill_perm_mm2 * scale_a),
                forchheimer_beta_per_mm: Some(xs.fill_beta_per_mm / scale_a.sqrt().max(0.2)),
                wetted_area_per_mm: Some(xs.fill_awet_per_mm),
            });
        } else {
            let use_void = match spec.passage_mode {
                PassageMode::InteriorVoid => true,
                PassageMode::SolidCore => false,
                PassageMode::Auto => {
                    if is_radial {
                        xs.void_count > 0
                    } else {
                        spec.node_id.is_none() && xs.void_count > 0
                    }
                }
                PassageMode::PorousFill => unreachable!(),
            };
            let (cnt, area0, perim0) = if use_void {
                (xs.void_count, xs.void_area, xs.void_perim)
            } else {
                (xs.outer_count, xs.outer_area, xs.outer_perim)
            };
            let p_def = deform_perimeters_mm
                .and_then(|p| p.get(idx).copied())
                .unwrap_or(perim0);
            let area_mm2 = (area0 + wall_sign * p_def * disp_mm).max(0.1 * area0);
            let perim_mm = if disp_mm.abs() > 0.0 && !is_radial {
                (perim0 * (area_mm2 / area0.max(1e-12)).sqrt()).max(1e-6)
            } else {
                perim0
            };
            let area_m2 = area_mm2 * 1e-6;
            let perim_m = perim_mm * 1e-3;
            let dh_mm = 4.0 * area_mm2 / perim_mm;
            let dh_m = dh_mm * 1e-3;
            let u_m_s = spec.mass_flow_kg_s / (spec.density_kg_m3 * area_m2);
            if idx == 0 {
                u_inlet_m_s = u_m_s;
            }
            let re = spec.density_kg_m3 * u_m_s * dh_m / spec.viscosity_pa_s;
            let rel_rough = (spec.roughness_mm / dh_mm.max(1e-6)).max(0.0);
            let f_d = darcy_friction_factor(re, rel_rough);
            let nu = internal_nusselt(re, pr, f_d);
            let h_conv = nu * spec.conductivity_w_m_k / dh_m.max(1e-9);
            let h_fsm = (h_conv / geom.solid_k_w_m_k) * 1e-3;

            if idx > 0 {
                let ds_m = (s_mm - geom.rows[idx - 1].s_raw) * 1e-3;
                let prev: &ChannelStation = &stations[idx - 1];
                let dh_mid_m = 0.5 * (prev.hydraulic_diameter_mm + dh_mm) * 1e-3;
                let u_mid = 0.5 * (prev.velocity_m_s + u_m_s);
                let f_mid = 0.5 * (prev.friction_factor + f_d);
                p_visc_loss_pa +=
                    f_mid * (ds_m / dh_mid_m.max(1e-9)) * 0.5 * spec.density_kg_m3 * u_mid * u_mid;

                if spec.mass_flow_kg_s > 1e-12 {
                    let h_mid = 0.5 * (prev.h_conv_w_m2_k + h_conv);
                    let perim_mid_m = 0.5 * (prev.wetted_perimeter_mm * 1e-3 + perim_m);
                    let t_w_mid = 0.5 * (prev.wall_temp_c + t_wall);
                    let ntu_step =
                        (h_mid * perim_mid_m * ds_m) / (spec.mass_flow_kg_s * spec.cp_j_kg_k);
                    t_bulk = t_w_mid + (t_bulk - t_w_mid) * (-ntu_step).exp();
                }
            }

            let dyn_change_pa =
                0.5 * spec.density_kg_m3 * (u_inlet_m_s * u_inlet_m_s - u_m_s * u_m_s);
            let p_static_mpa = spec.inlet_pressure_mpa + (dyn_change_pa - p_visc_loss_pa) * 1e-6;

            stations.push(ChannelStation {
                s_mm,
                passage_count: cnt,
                area_mm2,
                wetted_perimeter_mm: perim_mm,
                hydraulic_diameter_mm: dh_mm,
                velocity_m_s: u_m_s,
                reynolds: re,
                friction_factor: f_d,
                nusselt: nu,
                h_conv_w_m2_k: h_conv,
                h_fsm_per_mm: h_fsm,
                static_pressure_mpa: p_static_mpa,
                bulk_temp_c: t_bulk,
                wall_temp_c: t_wall,
                normal_disp_mm: disp_mm,
                fill_rho: None,
                porosity: None,
                permeability_mm2: None,
                forchheimer_beta_per_mm: None,
                wetted_area_per_mm: None,
            });
        }
    }

    let n = stations.len() as f64;
    let length_mm = stations.last().unwrap().s_mm - stations.first().unwrap().s_mm;
    let min_area_mm2 = stations
        .iter()
        .map(|s| s.area_mm2)
        .fold(f64::INFINITY, f64::min);
    let max_area_mm2 = stations.iter().map(|s| s.area_mm2).fold(0.0, f64::max);
    let mean_hydraulic_diameter_mm = stations
        .iter()
        .map(|s| s.hydraulic_diameter_mm)
        .sum::<f64>()
        / n;
    let mean_h_conv_w_m2_k = stations.iter().map(|s| s.h_conv_w_m2_k).sum::<f64>() / n;
    let mean_h_fsm_per_mm = stations.iter().map(|s| s.h_fsm_per_mm).sum::<f64>() / n;
    let mean_pressure_mpa = stations.iter().map(|s| s.static_pressure_mpa).sum::<f64>() / n;
    let mean_bulk_temp_c = stations.iter().map(|s| s.bulk_temp_c).sum::<f64>() / n;
    let outlet_pressure_mpa = stations.last().unwrap().static_pressure_mpa;
    let outlet_temp_c = stations.last().unwrap().bulk_temp_c;
    let total_heat_transfer_w =
        spec.mass_flow_kg_s * spec.cp_j_kg_k * (outlet_temp_c - spec.inlet_temp_c);

    let (mean_fill_rho, mean_porosity, mean_permeability_mm2, mean_wetted_area_per_mm) =
        if is_porous {
            (
                Some(stations.iter().filter_map(|s| s.fill_rho).sum::<f64>() / n),
                Some(stations.iter().filter_map(|s| s.porosity).sum::<f64>() / n),
                Some(
                    stations
                        .iter()
                        .filter_map(|s| s.permeability_mm2)
                        .sum::<f64>()
                        / n,
                ),
                Some(
                    stations
                        .iter()
                        .filter_map(|s| s.wetted_area_per_mm)
                        .sum::<f64>()
                        / n,
                ),
            )
        } else {
            (None, None, None, None)
        };

    ChannelProfileReport {
        axis: spec.axis,
        passage_mode: spec.passage_mode,
        slice_h_mm: geom.slice_h_mm,
        length_mm,
        min_area_mm2,
        max_area_mm2,
        mean_hydraulic_diameter_mm,
        viscous_pressure_drop_mpa: p_visc_loss_pa * 1e-6,
        outlet_pressure_mpa,
        outlet_temp_c,
        mean_h_conv_w_m2_k,
        mean_h_fsm_per_mm,
        mean_pressure_mpa,
        mean_bulk_temp_c,
        total_heat_transfer_w,
        mean_fill_rho,
        mean_porosity,
        mean_permeability_mm2,
        mean_wetted_area_per_mm,
        stations,
    }
}

/// Slice a `.fsm` document's SDF (and optional `fill` TPMS core) along `spec.axis` and solve the
/// 1D steady thermo-hydraulic profile across the extracted cross-sections.
pub fn analyze_sdf_channel(
    doc: &Document,
    spec: &ChannelFlowSpec,
) -> Result<ChannelProfileReport, String> {
    let geom = extract_channel_geometry(doc, spec, false)?;
    Ok(march_channel_from_geometry(&geom, spec, None, None, None))
}

fn bind_channel_bcs_with_h_scales(
    doc: &mut Document,
    report: &ChannelProfileReport,
    region: &str,
    thermal_case: &str,
    pressure_case: Option<&str>,
    h_area_scales: Option<&[f64]>,
) -> Result<(Convection, Option<Load>), String> {
    if !doc.regions.iter().any(|r| r.id == region) {
        return Err(format!("unknown region '{region}' in document"));
    }
    let coord = report.axis.spatial_coord();
    let h_samples: Vec<(f64, f64)> = report
        .stations
        .iter()
        .enumerate()
        .map(|(idx, st)| {
            let sc = h_area_scales
                .and_then(|s| s.get(idx).copied())
                .unwrap_or(1.0);
            (st.s_mm, (st.h_fsm_per_mm * sc).max(0.0))
        })
        .collect();
    let t_samples: Vec<(f64, f64)> = report
        .stations
        .iter()
        .map(|st| (st.s_mm, st.bulk_temp_c))
        .collect();
    let h_mean = if h_samples.is_empty() {
        report.mean_h_fsm_per_mm
    } else {
        h_samples.iter().map(|(_, v)| *v).sum::<f64>() / h_samples.len() as f64
    };
    let h_expr = SpatialFn::format_lerp(coord, &h_samples);
    let t_inf_expr = SpatialFn::format_lerp(coord, &t_samples);

    let conv_id = format!("chan_conv_{region}");
    let mut conv = Convection {
        id: conv_id.clone(),
        region: region.to_string(),
        h: h_mean,
        t_inf: report.mean_bulk_temp_c,
        h_expr,
        t_inf_expr,
        case: thermal_case.to_string(),
    };
    if let Some(existing) = doc
        .convections
        .iter_mut()
        .find(|c| c.id == conv_id || (c.region == region && c.case == thermal_case))
    {
        conv.id = existing.id.clone();
        *existing = conv.clone();
    } else {
        doc.convections.push(conv.clone());
    }

    let bound_load = if let Some(pcase) = pressure_case {
        let p_samples: Vec<(f64, f64)> = report
            .stations
            .iter()
            .map(|st| (st.s_mm, st.static_pressure_mpa.max(0.0)))
            .collect();
        let p_expr = SpatialFn::format_lerp(coord, &p_samples);
        let load_id = format!("chan_press_{region}");
        let load = Load {
            id: load_id.clone(),
            region: region.to_string(),
            kind: LoadKind::Pressure {
                mpa: report.mean_pressure_mpa.max(0.0),
                expr: p_expr,
            },
            case: pcase.to_string(),
        };
        if let Some(existing) = doc.loads.iter_mut().find(|l| l.id == load_id) {
            *existing = load.clone();
        } else {
            doc.loads.push(load.clone());
        }
        Some(load)
    } else {
        None
    };
    Ok((conv, bound_load))
}

/// Bind a solved [`ChannelProfileReport`]'s station-by-station convective film
/// (`h(s)`, `T_∞(s)` via `lerp(...)`) and internal fluid pressure `p(s)` onto `region` in `doc`.
pub fn bind_channel_bcs_to_region(
    doc: &mut Document,
    report: &ChannelProfileReport,
    region: &str,
    thermal_case: &str,
    pressure_case: Option<&str>,
) -> Result<(), String> {
    let _ = bind_channel_bcs_with_h_scales(doc, report, region, thermal_case, pressure_case, None)?;
    Ok(())
}

/// Seed placeholder `Convection` / `Pressure` BCs on `doc` before [`crate::prepare`] when
/// `doc.channel` is present so documents declaring `channel ...` need no redundant dummy BCs.
pub(crate) fn seed_channel_bcs_for_prepare(doc: &mut Document) -> Result<(), SetupError> {
    let Some(ch) = doc.channel.clone() else {
        return Ok(());
    };
    if !doc.regions.iter().any(|r| r.id == ch.region) {
        return Err(SetupError(format!(
            "channel: unknown region '{}' in document",
            ch.region
        )));
    }
    let has_conv = doc
        .convections
        .iter()
        .any(|c| c.region == ch.region && c.case == ch.thermal_case);
    if !has_conv {
        doc.convections.push(Convection {
            id: format!("chan_conv_{}", ch.region),
            region: ch.region.clone(),
            h: 0.01,
            t_inf: ch.tin,
            h_expr: None,
            t_inf_expr: None,
            case: ch.thermal_case.clone(),
        });
    }
    if let Some(ref pcase) = ch.pressure_case {
        let load_id = format!("chan_press_{}", ch.region);
        let has_load = doc
            .loads
            .iter()
            .any(|l| l.id == load_id || (l.region == ch.region && l.case == *pcase));
        if !has_load {
            doc.loads.push(Load {
                id: load_id,
                region: ch.region.clone(),
                kind: LoadKind::Pressure {
                    mpa: ch.pin.max(0.0),
                    expr: None,
                },
                case: pcase.clone(),
            });
        }
    }
    Ok(())
}

#[inline]
fn hat_weight(knots: &[f64], k: usize, s: f64) -> f64 {
    let n = knots.len();
    if n <= 1 {
        return 1.0;
    }
    if k == 0 {
        if s <= knots[0] {
            1.0
        } else if s >= knots[1] {
            0.0
        } else {
            (knots[1] - s) / (knots[1] - knots[0]).max(1e-15)
        }
    } else if k == n - 1 {
        if s >= knots[n - 1] {
            1.0
        } else if s <= knots[n - 2] {
            0.0
        } else {
            (s - knots[n - 2]) / (knots[n - 1] - knots[n - 2]).max(1e-15)
        }
    } else if s <= knots[k - 1] || s >= knots[k + 1] {
        0.0
    } else if s <= knots[k] {
        (s - knots[k - 1]) / (knots[k] - knots[k - 1]).max(1e-15)
    } else {
        (knots[k + 1] - s) / (knots[k + 1] - knots[k]).max(1e-15)
    }
}

/// Converge (or evaluate one-shot when `ch.fixed_point == false`) the 3D-FEA <-> 1D channel
/// coupling on an already-prepared `P2Mesh`, updating `doc`'s bound `Convection` / `Pressure` BCs.
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_channel_coupling_on_prepared(
    doc: &mut Document,
    mesh: &P2Mesh,
    facets: &[Facet],
    fixed: &[u8],
    mat: &materials::Material,
    young: &[f64],
    k_elem: &[f64],
    alpha_elem: &[Option<f64>],
    h_mesh: f64,
) -> Result<CoupledChannelResult, SetupError> {
    let ch = doc
        .channel
        .clone()
        .ok_or_else(|| SetupError("document has no `channel` specification".into()))?;
    let mut flow_spec = ChannelFlowSpec::from_doc_spec(&ch).map_err(SetupError)?;

    let region_fs = crate::region_facets(doc, &ch.region, mesh, facets, h_mesh)?;
    if region_fs.is_empty() {
        return Err(SetupError(format!(
            "channel: region '{}' does not touch the part's surface",
            ch.region
        )));
    }

    // Align default station span to the actual surface extent of `ch.region` so 1D enthalpy and
    // 3D surface heat-flux integration cover the identical physical boundary domain.
    if flow_spec.span_mm.is_none() {
        let mut s_min = f64::INFINITY;
        let mut s_max = f64::NEG_INFINITY;
        for &fi in &region_fs {
            for &ni in &facets[fi].nodes {
                let sc = flow_spec.axis.point_coord(mesh.nodes[ni as usize]);
                if sc < s_min {
                    s_min = sc;
                }
                if sc > s_max {
                    s_max = sc;
                }
            }
        }
        if s_max - s_min > 1e-4 {
            flow_spec.span_mm = Some([s_min, s_max]);
        }
    }

    let geom = extract_channel_geometry(doc, &flow_spec, true).map_err(SetupError)?;
    let knots: Vec<f64> = geom.rows.iter().map(|r| r.s_raw).collect();
    let n_st = knots.len();

    // Trapezoidal axial/radial quadrature weights Δs_k on the 1D station grid.
    let mut ds_weights_mm = vec![0.0f64; n_st];
    for k in 0..n_st {
        ds_weights_mm[k] = if k == 0 {
            0.5 * (knots[1] - knots[0])
        } else if k == n_st - 1 {
            0.5 * (knots[n_st - 1] - knots[n_st - 2])
        } else {
            0.5 * (knots[k + 1] - knots[k - 1])
        }
        .max(1e-9);
    }

    // Precompute exact 9-point Duffy hat-basis node weights on `region_fs` via `element_robin_spatial`.
    let facet_normals: Vec<[f64; 3]> = region_fs
        .iter()
        .map(|&fi| facets[fi].normal(mesh))
        .collect();
    let mut hat_node_w: Vec<Vec<[f64; 6]>> = vec![vec![[0.0; 6]; region_fs.len()]; n_st];
    let mut hat_area_mm2 = vec![0.0f64; n_st];
    let axis = flow_spec.axis;
    for k in 0..n_st {
        for (lf, &fi) in region_fs.iter().enumerate() {
            let f_nodes = facets[fi].nodes;
            let (m_h, l_one, _) = element_robin_spatial(mesh, &f_nodes, |p| {
                Ok((hat_weight(&knots, k, axis.point_coord(p)), 1.0))
            })
            .map_err(SetupError)?;
            let mut row_sums = [0.0f64; 6];
            for i in 0..6 {
                hat_area_mm2[k] += l_one[i];
                for j in 0..6 {
                    row_sums[j] += m_h[i][j];
                }
            }
            hat_node_w[k][lf] = row_sums;
        }
    }

    let region_perims_mm: Vec<f64> = (0..n_st)
        .map(|k| (hat_area_mm2[k] / ds_weights_mm[k]).max(1e-6))
        .collect();

    let has_supports = fixed.iter().any(|&m| m != 0);
    let can_deform = ch.compliance_feedback && has_supports;
    let alphas_zero_or_val: Vec<f64> = alpha_elem.iter().map(|a| a.unwrap_or(0.0)).collect();
    let th_ref = ThermalRefData::new();
    let solid_k_w_mm_k = geom.solid_k_w_m_k * 1e-3;

    let max_iters = if ch.fixed_point {
        ch.max_iters.clamp(1, 200)
    } else {
        1
    };
    let tol_c = ch.tol.max(1e-6);

    let mut t_wall = vec![flow_spec.wall_temp_c; n_st];
    let mut delta_n = vec![0.0f64; n_st];
    let mut prev_res: Option<Vec<f64>> = None;
    let mut omega = 1.0f64;

    let mut history = Vec::with_capacity(max_iters);
    let mut converged = !ch.fixed_point;
    let mut initial_wall_max_c = flow_spec.wall_temp_c;
    let mut last_report: Option<ChannelProfileReport> = None;
    let mut last_conv: Option<Convection> = None;
    let mut last_load: Option<Load> = None;
    let mut last_q_3d_w = 0.0f64;
    let mut final_wall_res_c = 0.0f64;

    for iter in 1..=max_iters {
        let rep = march_channel_from_geometry(
            &geom,
            &flow_spec,
            Some(&t_wall),
            if can_deform { Some(&delta_n) } else { None },
            Some(&region_perims_mm),
        );

        // Refer the 1D convective conductance G_k = h_conv_k * P_w_k * Δs_k to the 3D mesh facet area
        // W_k = hat_area_mm2[k] so ∫_{Γ_region} h_region (T_wall - T_bulk) dA matches ∫ G(s)(T_wall - T_bulk) ds.
        let h_scales: Vec<f64> = rep
            .stations
            .iter()
            .enumerate()
            .map(|(k, st)| {
                let d_a_1d = st.wetted_perimeter_mm * ds_weights_mm[k];
                if hat_area_mm2[k] > 1e-9 {
                    (d_a_1d / hat_area_mm2[k]).clamp(0.05, 250.0)
                } else {
                    1.0
                }
            })
            .collect();

        let (bound_conv, bound_load) = bind_channel_bcs_with_h_scales(
            doc,
            &rep,
            &ch.region,
            &ch.thermal_case,
            ch.pressure_case.as_deref(),
            Some(&h_scales),
        )
        .map_err(SetupError)?;

        // Solve 3D P2 steady conduction on the shared mesh.
        let d_bc = crate::case_temperatures(doc, mesh, facets, &ch.thermal_case, h_mesh)?;
        let (robin, spatial_robin) =
            crate::case_convections_all(doc, mesh, facets, &ch.thermal_case, h_mesh)?;
        let (flux, spatial_flux) =
            crate::case_heat_fluxes_all(doc, mesh, facets, &ch.thermal_case, h_mesh)?;
        let (t_nodal, _) = solve_conduction_spatial(
            mesh,
            &d_bc,
            k_elem,
            &robin,
            &spatial_robin,
            &flux,
            &spatial_flux,
            SolverOptions::default(),
        )
        .map_err(SetupError)?;

        // Exact 9-point Duffy weak-form 3D convective heat extraction Q_3D (W) across `region_fs`.
        let lets: Vec<(String, f64)> = doc
            .lets
            .iter()
            .map(|lv| (lv.name.clone(), lv.value))
            .collect();
        let h_fn = bound_conv
            .h_expr
            .as_deref()
            .map(|src| SpatialFn::compile_with_lets(src, &lets))
            .transpose()
            .map_err(SetupError)?;
        let tinf_fn = bound_conv
            .t_inf_expr
            .as_deref()
            .map(|src| SpatialFn::compile_with_lets(src, &lets))
            .transpose()
            .map_err(SetupError)?;
        let mut q_3d_fsm = 0.0f64;
        for &fi in &region_fs {
            let f_nodes = facets[fi].nodes;
            let (m_h, l_ht, _) = element_robin_spatial(mesh, &f_nodes, |p| {
                let hv = h_fn.as_ref().map_or(bound_conv.h, |f| f.eval(p));
                let tv = tinf_fn.as_ref().map_or(bound_conv.t_inf, |f| f.eval(p));
                Ok((hv, tv))
            })
            .map_err(SetupError)?;
            for i in 0..6 {
                let mut m_t = 0.0f64;
                for j in 0..6 {
                    m_t += m_h[i][j] * t_nodal[f_nodes[j] as usize];
                }
                q_3d_fsm += m_t - l_ht[i];
            }
        }
        let q_3d_w = solid_k_w_mm_k * q_3d_fsm;

        // Optional 3D thermo-elastic + pressure clearance deformation feedback δ_n(s).
        let u_nodal_opt = if can_deform {
            let t_ref = doc.solve.t_ref.unwrap_or(20.0);
            let dt: Vec<f64> = t_nodal.iter().map(|ti| ti - t_ref).collect();
            let mut f_comb = if alphas_zero_or_val.iter().any(|&a| a.abs() > 1e-18) {
                thermal_load_multi(mesh, &dt, young, mat.nu, &alphas_zero_or_val, &th_ref)
            } else {
                vec![0.0; mesh.nodes.len() * 3]
            };
            if let Some(ref pcase) = ch.pressure_case {
                let f_p = crate::case_force(doc, mesh, facets, pcase, h_mesh)?;
                for (dst, src) in f_comb.iter_mut().zip(f_p.iter()) {
                    *dst += *src;
                }
            }
            let prob = Problem {
                mesh: mesh.clone(),
                material: Material::iso(young.to_vec(), mat.nu),
                fixed: fixed.to_vec(),
                force: f_comb,
            };
            let (u_vec, _) = solve(&prob, SolverOptions::default()).map_err(SetupError)?;
            Some(u_vec)
        } else {
            None
        };

        // Sample T_wall_3D(s_k) and δ_n(s_k) via the precomputed 9-point Duffy hat-basis projection.
        let mut t_wall_raw = vec![0.0f64; n_st];
        let mut delta_n_raw = vec![0.0f64; n_st];
        for k in 0..n_st {
            let w_tot = hat_area_mm2[k];
            if w_tot <= 1e-12 {
                t_wall_raw[k] = t_wall[k];
                delta_n_raw[k] = delta_n[k];
                continue;
            }
            let mut sum_t = 0.0f64;
            let mut sum_un = 0.0f64;
            for (lf, &fi) in region_fs.iter().enumerate() {
                let f_nodes = facets[fi].nodes;
                let nf = facet_normals[lf];
                let hw = &hat_node_w[k][lf];
                for j in 0..6 {
                    let ni = f_nodes[j] as usize;
                    sum_t += hw[j] * t_nodal[ni];
                    if let Some(ref u_vec) = u_nodal_opt {
                        let un = u_vec[3 * ni] * nf[0]
                            + u_vec[3 * ni + 1] * nf[1]
                            + u_vec[3 * ni + 2] * nf[2];
                        sum_un += hw[j] * un;
                    }
                }
            }
            t_wall_raw[k] = sum_t / w_tot;
            delta_n_raw[k] = sum_un / w_tot;
        }

        if iter == 1 {
            initial_wall_max_c = t_wall_raw.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        }

        let mut max_dt = 0.0f64;
        let mut sum_sq_dt = 0.0f64;
        let mut max_du_mm = 0.0f64;
        let mut res_vec = Vec::with_capacity(if can_deform { 2 * n_st } else { n_st });
        for k in 0..n_st {
            let rt = t_wall_raw[k] - t_wall[k];
            max_dt = max_dt.max(rt.abs());
            sum_sq_dt += rt * rt;
            res_vec.push(rt / 50.0);
        }
        if can_deform {
            for k in 0..n_st {
                let ru = delta_n_raw[k] - delta_n[k];
                max_du_mm = max_du_mm.max(ru.abs());
                res_vec.push(ru / 0.05);
            }
        }
        let rms_dt = (sum_sq_dt / n_st as f64).sqrt();
        let max_disp_um = delta_n_raw
            .iter()
            .map(|u| u.abs() * 1e3)
            .fold(0.0, f64::max);

        // Küttler–Wall recursive vector Aitken Δ² relaxation factor ω_k.
        if iter >= 2 {
            if let Some(ref r_prev) = prev_res {
                let mut num = 0.0f64;
                let mut den = 0.0f64;
                for (rp, rc) in r_prev.iter().zip(res_vec.iter()) {
                    let dr = *rc - *rp;
                    num += *rp * dr;
                    den += dr * dr;
                }
                if den > 1e-28 {
                    omega = (-omega * num / den).clamp(0.15, 2.0);
                } else {
                    omega = 0.85;
                }
            }
        }

        history.push(ChannelFixedPointIter {
            iter,
            max_wall_delta_c: max_dt,
            rms_wall_delta_c: rms_dt,
            aitken_omega: omega,
            q_1d_w: rep.total_heat_transfer_w,
            q_3d_w,
            outlet_temp_c: rep.outlet_temp_c,
            pressure_drop_kpa: rep.viscous_pressure_drop_mpa * 1e3,
            max_normal_disp_um: max_disp_um,
        });

        final_wall_res_c = max_dt;
        last_q_3d_w = q_3d_w;

        if !ch.fixed_point {
            // One-shot mode: record sampled 3D wall temperature on the station table without re-solving.
            let mut one_shot_rep = rep;
            for (k, st) in one_shot_rep.stations.iter_mut().enumerate() {
                st.wall_temp_c = t_wall_raw[k];
                st.normal_disp_mm = delta_n_raw[k];
            }
            last_report = Some(one_shot_rep);
            last_conv = Some(bound_conv);
            last_load = bound_load;
            break;
        }

        let u_converged = !can_deform || max_du_mm * 1e3 <= (tol_c * 0.25).max(1e-3);
        if max_dt <= tol_c && u_converged {
            t_wall = t_wall_raw;
            delta_n = delta_n_raw;
            let final_rep = march_channel_from_geometry(
                &geom,
                &flow_spec,
                Some(&t_wall),
                if can_deform { Some(&delta_n) } else { None },
                Some(&region_perims_mm),
            );
            let final_scales: Vec<f64> = final_rep
                .stations
                .iter()
                .enumerate()
                .map(|(k, st)| {
                    let d_a_1d = st.wetted_perimeter_mm * ds_weights_mm[k];
                    if hat_area_mm2[k] > 1e-9 {
                        (d_a_1d / hat_area_mm2[k]).clamp(0.05, 250.0)
                    } else {
                        1.0
                    }
                })
                .collect();
            let (fc, fl) = bind_channel_bcs_with_h_scales(
                doc,
                &final_rep,
                &ch.region,
                &ch.thermal_case,
                ch.pressure_case.as_deref(),
                Some(&final_scales),
            )
            .map_err(SetupError)?;
            last_report = Some(final_rep);
            last_conv = Some(fc);
            last_load = fl;
            converged = true;
            break;
        }

        for k in 0..n_st {
            t_wall[k] += omega * (t_wall_raw[k] - t_wall[k]);
            if can_deform {
                delta_n[k] += omega * (delta_n_raw[k] - delta_n[k]);
            }
        }
        prev_res = Some(res_vec);
        last_report = Some(rep);
        last_conv = Some(bound_conv);
        last_load = bound_load;
    }

    let profile = last_report.expect("at least 1 channel iteration executed");
    let q_1d_w = profile.total_heat_transfer_w;
    let q_scale = q_1d_w.abs().max(last_q_3d_w.abs()).max(1e-9);
    let energy_balance_rel_err = (q_1d_w - last_q_3d_w).abs() / q_scale;
    let converged_wall_max_c = profile
        .stations
        .iter()
        .map(|s| s.wall_temp_c)
        .fold(f64::NEG_INFINITY, f64::max);
    let converged_wall_mean_c = profile.stations.iter().map(|s| s.wall_temp_c).sum::<f64>()
        / profile.stations.len().max(1) as f64;
    let max_clearance_change_um = profile
        .stations
        .iter()
        .map(|s| s.normal_disp_mm.abs() * 1e3)
        .fold(0.0, f64::max);

    Ok(CoupledChannelResult {
        region: ch.region,
        thermal_case: ch.thermal_case,
        pressure_case: ch.pressure_case,
        fixed_point: ch.fixed_point,
        compliance_feedback: can_deform,
        converged,
        iterations: history.len(),
        tol_c,
        final_wall_residual_c: final_wall_res_c,
        q_1d_w,
        q_3d_w: last_q_3d_w,
        energy_balance_rel_err,
        initial_wall_max_c,
        converged_wall_max_c,
        converged_wall_mean_c,
        max_clearance_change_um,
        residual_history: history,
        profile,
        bound_convection: last_conv,
        bound_pressure_load: last_load,
    })
}

/// Converge the coupled 3D-FEA <-> 1D SDF/porous-TPMS channel fixed-point loop on `doc` and return
/// both the updated [`Document`] (with converged `lerp(s, ...)` `Convection` / `Pressure` BCs) and
/// the solved [`crate::Analysis`] (carrying `analysis.channel`).
pub fn solve_coupled_channel_3d_fixed_point(
    doc: &Document,
    spec: &ChannelCouplingSpec,
    res: crate::Resolution,
    clock: crate::Clock,
) -> Result<(Document, crate::Analysis), SetupError> {
    let mut working = doc.clone();
    working.channel = Some(spec.clone());
    let analysis = crate::analyse(&working, res, clock)?;
    if let Some(ref ch_res) = analysis.channel {
        ch_res.apply_bound_bcs(&mut working);
    }
    Ok((working, analysis))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{analyse, Resolution};
    use fieldsmith_doc::fsm;

    fn zero_clock() -> f64 {
        0.0
    }

    #[test]
    fn cylindrical_pipe_bore_matches_exact_area_hydraulic_diameter_and_poiseuille_drop() {
        let src = "\
fieldsmith 1
name \"Circular Pipe Bore\"
material ss316l
cylinder outer r=10 h=100 at=(0, 0, 50)
cylinder bore r=5 h=104 at=(0, 0, 50) subtract
";
        let doc = fsm::parse(src).expect("parse");
        let spec = ChannelFlowSpec {
            axis: ChannelAxis::Z,
            passage_mode: PassageMode::InteriorVoid,
            stations: 21,
            span_mm: Some([5.0, 95.0]),
            slice_h_mm: Some(0.25),
            mass_flow_kg_s: 0.005,
            density_kg_m3: 1000.0,
            viscosity_pa_s: 1.0e-3,
            conductivity_w_m_k: 0.60,
            cp_j_kg_k: 4180.0,
            roughness_mm: 0.0,
            inlet_pressure_mpa: 0.20,
            inlet_temp_c: 20.0,
            wall_temp_c: 80.0,
            node_id: None,
        };
        let rep = analyze_sdf_channel(&doc, &spec).expect("channel solve");
        let exact_area = std::f64::consts::PI * 25.0;
        let exact_dh = 10.0;
        assert!((rep.min_area_mm2 - exact_area).abs() / exact_area < 0.005);
        assert!((rep.mean_hydraulic_diameter_mm - exact_dh).abs() / exact_dh < 0.005);

        let q_m3_s = 0.005 / 1000.0;
        let dp_exact_mpa =
            (128.0 * 1.0e-3 * 0.09 * q_m3_s / (std::f64::consts::PI * 0.01_f64.powi(4))) * 1e-6;
        let rel_dp_err =
            (rep.viscous_pressure_drop_mpa - dp_exact_mpa).abs() / dp_exact_mpa.max(1e-18);
        assert!(rel_dp_err < 0.015);
    }

    #[test]
    fn converging_diverging_bore_accelerates_at_throat_and_binds_to_3d_fea() {
        let src = "\
fieldsmith 1
name \"Cooled Venturi Liner\"
material cucrzr
cylinder shell r=16 h=60 at=(0, 0, 30)
revolve bore angle=360 profile=[(0, 0), (8, 0), (4.5, 30), (8, 60), (0, 60)] subtract
region inner_wall = bore.all
region outer_wall = shell.side
region mount = shell.bottom
support fix_mount mount fixed=xyz
heatflux hot_wall outer_wall q=0.8 case=\"HotFire\"
solve tref=20
";
        let mut doc = fsm::parse(src).expect("parse");
        let spec = ChannelFlowSpec {
            axis: ChannelAxis::Z,
            stations: 25,
            span_mm: Some([4.0, 56.0]),
            slice_h_mm: Some(0.35),
            mass_flow_kg_s: 0.18,
            ..Default::default()
        };
        let rep = analyze_sdf_channel(&doc, &spec).expect("venturi channel");
        assert!(rep.min_area_mm2 < 66.0 && rep.min_area_mm2 > 60.0);
        assert!(rep.max_area_mm2 > 160.0);

        let inlet = rep.stations.first().unwrap();
        let throat = rep
            .stations
            .iter()
            .min_by(|a, b| a.area_mm2.partial_cmp(&b.area_mm2).unwrap())
            .unwrap();
        assert!(throat.velocity_m_s > 2.4 * inlet.velocity_m_s);
        assert!(throat.h_conv_w_m2_k > 1.8 * inlet.h_conv_w_m2_k);

        bind_channel_bcs_to_region(
            &mut doc,
            &rep,
            "inner_wall",
            "HotFire",
            Some("InternalPressure"),
        )
        .expect("bind BCs");
        assert!(doc.convections[0]
            .h_expr
            .as_deref()
            .unwrap_or("")
            .starts_with("lerp(z,"));
        assert!(doc.convections[0]
            .t_inf_expr
            .as_deref()
            .unwrap_or("")
            .starts_with("lerp(z,"));
        let printed = fsm::print(&doc);
        let reparsed = fsm::parse(&printed).expect("round-trip bound channel .fsm");
        assert_eq!(reparsed.convections, doc.convections);
        assert_eq!(reparsed.loads, doc.loads);

        let fea = analyse(&doc, Resolution::Dofs(12_000), zero_clock)
            .expect("3D FEA with bound spatial channel BCs");
        assert_eq!(fea.cases.len(), 2);
        assert!(fea
            .cases
            .iter()
            .all(|c| c.solve.converged && c.max_vm_elem > 0.0));
    }

    #[test]
    fn porous_fill_unifies_with_declarative_sections_and_fixed_point_closes_energy_balance() {
        // 1. Radial porous_fill matches A27 section properties to machine precision.
        let radial_src = "\
fieldsmith 1
name \"Radial Porous Annulus\"
material ti64
cylinder core_annulus r=20 h=4 at=(0, 0, 2)
cylinder hub r=5 h=6 at=(0, 0, 2) subtract
fill gyroid sheet cell=4.0 skin=1.0 rho=(0.3, 0.7) curve=1.0 wall=0.3
";
        let rdoc = fsm::parse(radial_src).expect("parse radial");
        let rrep = analyze_sdf_channel(
            &rdoc,
            &ChannelFlowSpec {
                axis: ChannelAxis::R,
                passage_mode: PassageMode::PorousFill,
                stations: 14,
                span_mm: Some([6.0, 19.0]),
                slice_h_mm: Some(0.1),
                mass_flow_kg_s: 0.05,
                ..Default::default()
            },
        )
        .expect("radial porous_fill");
        let exact_a_in = 2.0 * std::f64::consts::PI * 6.0 * 2.0;
        let exact_a_out = 2.0 * std::f64::consts::PI * 19.0 * 2.0;
        assert!((rrep.stations[0].area_mm2 - exact_a_in).abs() / exact_a_in < 1e-4);
        assert!((rrep.stations.last().unwrap().area_mm2 - exact_a_out).abs() / exact_a_out < 1e-4);
        assert!(rrep.mean_permeability_mm2.unwrap_or(0.0) > 1e-3);

        // 2. Converged 3D-FEA <-> 1D porous_fill fixed point with compliance feedback closes Q_1D == Q_3D.
        let fp_src = "\
fieldsmith 1
name \"Fixed-Point Cooled Gyroid Liner\"
material ss316l
cylinder jacket r=14 h=48 at=(0, 0, 24)
cylinder bore r=6 h=52 at=(0, 0, 24) subtract
region bore_wall = bore.side
region outer_wall = jacket.side
region base = jacket.bottom
support fix_base base fixed=xyz
heatflux hot_q outer_wall q=0.35 case=\"Thermal\"
fill gyroid sheet cell=4.0 skin=1.0 rho=(0.25, 0.45) curve=1.0 wall=0.30
channel region=bore_wall axis=z mode=porous_fill stations=15 span=(0, 48) mdot=0.025 pin=1.2 tin=22 twall=140 thermal_case=\"Thermal\" pressure_case=\"Pressure\" fixed_point=true tol=0.02 max_iters=12 compliance_feedback=true
solve tref=22
";
        let doc = fsm::parse(fp_src).expect("parse fp");
        assert!(doc.validate().is_empty(), "validate: {:?}", doc.validate());
        let printed = fsm::print(&doc);
        let reparsed = fsm::parse(&printed).expect("reparse");
        assert_eq!(reparsed.channel, doc.channel);

        let a = analyse(&doc, Resolution::Dofs(10_000), zero_clock).expect("fixed-point analyse");
        let ch = a.channel.as_ref().expect("channel result attached");
        assert!(ch.converged, "expected convergence: {ch:?}");
        assert!(
            ch.iterations >= 2 && ch.iterations <= 8,
            "aitken iterations={}",
            ch.iterations
        );
        assert!(ch.final_wall_residual_c <= 0.02);
        assert!(
            ch.energy_balance_rel_err < 0.015,
            "Q_1D={} W vs Q_3D={} W (rel_err={})",
            ch.q_1d_w,
            ch.q_3d_w,
            ch.energy_balance_rel_err
        );
        assert!(ch.max_clearance_change_um > 0.01);
    }
}
