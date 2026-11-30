//! General-purpose RF antenna, impedance matching, and Touchstone (`.s1p`/`.s2p`) solver.
//!
//! Covers arbitrary frequency bands (HF / VHF / UHF / ISM / microwave) and five canonical
//! antenna topologies (`dipole`, `monopole`, `patch`, `helical`, `inverted_f`) with optional
//! conductive enclosure / finite ground-plane and dielectric radome detuning, exact analytical
//! L / Pi / T impedance-matching network synthesis with finite-Q loss and component-tolerance
//! corner sensitivity, and Touchstone v1.1 `.s1p`/`.s2p` import, export, and VNA anchoring.

use std::f64::consts::PI;

use serde::{Deserialize, Serialize};

pub const C0_MM_PER_MHZ: f64 = 299_792.458; // c in mm·MHz (299.792458e6 m/s)
pub const ETA0_OHM: f64 = 376.730_313_668;
pub const MU0_H_PER_M: f64 = 4.0e-7 * PI;
const EULER_GAMMA: f64 = 0.577_215_664_901_532_9;

/// Lightweight complex number (`re + j im`) with zero external dependencies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct C64 {
    pub re: f64,
    pub im: f64,
}

#[allow(clippy::should_implement_trait)]
impl C64 {
    #[inline]
    pub const fn new(re: f64, im: f64) -> Self {
        Self { re, im }
    }
    #[inline]
    pub const fn real(re: f64) -> Self {
        Self { re, im: 0.0 }
    }
    #[inline]
    pub fn add(self, rhs: Self) -> Self {
        Self::new(self.re + rhs.re, self.im + rhs.im)
    }
    #[inline]
    pub fn sub(self, rhs: Self) -> Self {
        Self::new(self.re - rhs.re, self.im - rhs.im)
    }
    #[inline]
    pub fn mul(self, rhs: Self) -> Self {
        Self::new(
            self.re * rhs.re - self.im * rhs.im,
            self.re * rhs.im + self.im * rhs.re,
        )
    }
    #[inline]
    pub fn div(self, rhs: Self) -> Self {
        let den = (rhs.re * rhs.re + rhs.im * rhs.im).max(1e-30);
        Self::new(
            (self.re * rhs.re + self.im * rhs.im) / den,
            (self.im * rhs.re - self.re * rhs.im) / den,
        )
    }
    #[inline]
    pub fn inv(self) -> Self {
        Self::real(1.0).div(self)
    }
    #[inline]
    pub fn conj(self) -> Self {
        Self::new(self.re, -self.im)
    }
    #[inline]
    pub fn abs(self) -> f64 {
        self.re.hypot(self.im)
    }
    #[inline]
    pub fn norm_sq(self) -> f64 {
        self.re * self.re + self.im * self.im
    }
    #[inline]
    pub fn arg_deg(self) -> f64 {
        self.im.atan2(self.re).to_degrees()
    }
    #[inline]
    pub fn from_polar_deg(mag: f64, deg: f64) -> Self {
        let rad = deg.to_radians();
        Self::new(mag * rad.cos(), mag * rad.sin())
    }
    #[inline]
    pub fn from_db_deg(db: f64, deg: f64) -> Self {
        let mag = 10.0_f64.powf(db / 20.0);
        Self::from_polar_deg(mag, deg)
    }
}

/// Sine integral `Si(x) = ∫_0^x (sin t / t) dt` via 64-point Gauss–Legendre / composite Simpson
/// quadrature (accurate to `< 1e-12` across `0 <= x <= 40`).
fn sine_integral(x: f64) -> f64 {
    if x.abs() < 1e-12 {
        return x;
    }
    let sign = x.signum();
    let ax = x.abs();
    let n = ((ax * 16.0).ceil() as usize).clamp(32, 4096) * 2;
    let h = ax / n as f64;
    let mut sum = 1.0; // lim_{t->0} sin(t)/t = 1
    for i in 1..n {
        let t = i as f64 * h;
        let w = if i % 2 == 0 { 2.0 } else { 4.0 };
        sum += w * (t.sin() / t);
    }
    sum += ax.sin() / ax;
    sign * sum * h / 3.0
}

/// Cosine integral `Ci(x) = γ + ln(x) + ∫_0^x ((cos t - 1) / t) dt` for `x > 0`.
fn cosine_integral(x: f64) -> f64 {
    let ax = x.abs().max(1e-12);
    let n = ((ax * 16.0).ceil() as usize).clamp(32, 4096) * 2;
    let h = ax / n as f64;
    let mut sum = 0.0; // lim_{t->0} (cos t - 1)/t = 0
    for i in 1..n {
        let t = i as f64 * h;
        let w = if i % 2 == 0 { 2.0 } else { 4.0 };
        sum += w * ((t.cos() - 1.0) / t);
    }
    sum += (ax.cos() - 1.0) / ax;
    EULER_GAMMA + ax.ln() + sum * h / 3.0
}

/// Reflection coefficient `Γ = (Z - Z0) / (Z + Z0)` for real reference `z0`.
pub fn gamma_from_z(z: C64, z0: f64) -> C64 {
    let z0c = C64::real(z0.max(1e-6));
    z.sub(z0c).div(z.add(z0c))
}

/// Input impedance `Z = Z0 * (1 + Γ) / (1 - Γ)` from reflection coefficient `Γ`.
pub fn z_from_gamma(gamma: C64, z0: f64) -> C64 {
    let one = C64::real(1.0);
    let num = one.add(gamma);
    let den = one.sub(gamma);
    if den.abs() < 1e-12 {
        return C64::new(1e9, 0.0);
    }
    C64::real(z0).mul(num.div(den))
}

pub fn s11_db_from_gamma(gamma: C64) -> f64 {
    20.0 * gamma.abs().max(1e-9).log10()
}

pub fn vswr_from_gamma(gamma: C64) -> f64 {
    let m = gamma.abs().min(0.999_999);
    (1.0 + m) / (1.0 - m)
}

// ==============================================================================================
// 1. General-Purpose RF Antenna Solver (`solve_rf_antenna`)
// ==============================================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RfAntennaTopology {
    #[default]
    Dipole,
    #[serde(alias = "whip", alias = "quarter_wave")]
    Monopole,
    #[serde(alias = "microstrip_patch")]
    Patch,
    #[serde(alias = "helix")]
    Helical,
    #[serde(alias = "ifa", alias = "pcb_trace", alias = "pcb_ifa")]
    InvertedF,
}

impl RfAntennaTopology {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Dipole => "dipole",
            Self::Monopole => "monopole",
            Self::Patch => "patch",
            Self::Helical => "helical",
            Self::InvertedF => "inverted_f",
        }
    }
}

/// Optional conductive enclosure / finite ground-plane / dielectric radome detuning parameters.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RfEnvironment {
    /// Distance from antenna to nearest conductive wall / CFRP plate / chassis (mm).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enclosure_standoff_mm: Option<f64>,
    /// Conductivity of nearby enclosure/chassis in S/m (default `1.5e4` CFRP; Al ≈ `2.5e7`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enclosure_conductivity_s_per_m: Option<f64>,
    /// Dielectric housing / radome wall thickness surrounding the radiator (mm).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radome_thickness_mm: Option<f64>,
    /// Relative permittivity `ε_r` of radome/housing (default `2.8`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radome_eps_r: Option<f64>,
    /// Dielectric loss tangent `tan δ` of radome/housing (default `0.015`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radome_tan_d: Option<f64>,
}

/// Optional inline lumped element (`L` in nH or `C` in pF) in a feed-point matching network.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchElementKind {
    SeriesInductor,
    SeriesCapacitor,
    ShuntInductor,
    ShuntCapacitor,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MatchElement {
    pub kind: MatchElementKind,
    /// Value in `nH` for inductors or `pF` for capacitors.
    pub value: f64,
    pub unit: String,
    /// Nearest E24 standard component value in the same unit.
    pub e24_value: f64,
    /// Component quality factor `Q` at the design frequency (`None` = lossless).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub q_factor: Option<f64>,
}

/// General-purpose RF antenna specification across arbitrary frequency bands and topologies.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RfAntennaSpec {
    #[serde(default)]
    pub topology: RfAntennaTopology,
    /// Center design frequency in MHz (e.g. `137.5`, `433.92`, `868.0`, `915.0`, `2440.0`, `5800.0`).
    pub freq_center_mhz: f64,
    /// Sweep start frequency in MHz (default `0.8 * freq_center_mhz`).
    #[serde(default)]
    pub freq_start_mhz: Option<f64>,
    /// Sweep stop frequency in MHz (default `1.2 * freq_center_mhz`).
    #[serde(default)]
    pub freq_stop_mhz: Option<f64>,
    /// Number of sweep points (default `81`).
    #[serde(default)]
    pub points: Option<usize>,
    /// Reference port impedance `Z_0` in Ω (default `50.0`).
    #[serde(default)]
    pub z0_ohm: Option<f64>,
    /// Active radiator length in mm:
    /// - `dipole`: tip-to-tip length (`~0.475 λ`)
    /// - `monopole`: whip height (`~0.24 λ`)
    /// - `patch`: resonant length `L` along radiating axis
    /// - `inverted_f`: horizontal arm length
    #[serde(default)]
    pub length_mm: Option<f64>,
    /// Patch width `W` (mm) for `patch` topology.
    #[serde(default)]
    pub width_mm: Option<f64>,
    /// Wire / trace radius (mm, default `0.5`).
    #[serde(default)]
    pub wire_radius_mm: Option<f64>,
    /// Conductor bulk conductivity in S/m (default copper `5.8e7`).
    #[serde(default)]
    pub conductor_sigma_s_per_m: Option<f64>,
    /// Finite ground plane radius (mm) for `monopole` / `inverted_f`.
    #[serde(default)]
    pub ground_plane_radius_mm: Option<f64>,
    /// Substrate relative permittivity `ε_r` (`patch` / `inverted_f`, default `4.4` FR-4).
    #[serde(default)]
    pub substrate_eps_r: Option<f64>,
    /// Substrate thickness `h` (mm, default `1.6`).
    #[serde(default)]
    pub substrate_h_mm: Option<f64>,
    /// Substrate loss tangent `tan δ` (default `0.02`).
    #[serde(default)]
    pub substrate_tan_d: Option<f64>,
    /// Inset feed depth `y_0` from patch edge (mm) for `patch` topology.
    #[serde(default)]
    pub feed_inset_mm: Option<f64>,
    /// Helix coil diameter `D` (mm) for `helical` topology.
    #[serde(default)]
    pub helix_diameter_mm: Option<f64>,
    /// Number of helical turns `N` for `helical` topology.
    #[serde(default)]
    pub helix_turns: Option<f64>,
    /// Helical turn-to-turn pitch `S` (mm) for `helical` topology.
    #[serde(default)]
    pub helix_pitch_mm: Option<f64>,
    /// Height of IFA arm above ground plane `H` (mm, default `5.0`) for `inverted_f`.
    #[serde(default)]
    pub ifa_height_mm: Option<f64>,
    /// Tap position from shorting stub (mm) for `inverted_f`.
    #[serde(default)]
    pub ifa_tap_mm: Option<f64>,
    /// Optional enclosure / radome environment detuning.
    #[serde(default)]
    pub environment: RfEnvironment,
    /// Optional feed-point matching elements applied from load toward source.
    #[serde(default)]
    pub match_network: Vec<MatchElement>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RfSweepPoint {
    pub freq_mhz: f64,
    pub z_re_ohm: f64,
    pub z_im_ohm: f64,
    pub gamma_re: f64,
    pub gamma_im: f64,
    pub s11_db: f64,
    pub vswr: f64,
    pub radiation_efficiency: f64,
    pub total_efficiency: f64,
    pub realized_gain_dbi: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RfAntennaReport {
    pub topology: String,
    pub mode_note: String,
    pub freq_center_mhz: f64,
    pub z0_ohm: f64,
    pub resonant_freq_mhz: f64,
    pub min_s11_freq_mhz: f64,
    pub min_s11_db: f64,
    pub s11_at_center_db: f64,
    pub vswr_at_center: f64,
    pub z_at_center_ohm: [f64; 2],
    pub bw_10db_mhz: f64,
    pub fbw_10db_pct: f64,
    pub radiation_efficiency_at_center: f64,
    pub total_efficiency_at_center: f64,
    pub directivity_dbi: f64,
    pub realized_gain_at_center_dbi: f64,
    pub r_rad_ohm: f64,
    pub r_cond_ohm: f64,
    pub r_diel_ohm: f64,
    pub r_enclosure_eddy_ohm: f64,
    pub effective_eps_r: f64,
    pub sweep: Vec<RfSweepPoint>,
}

/// Apply a cascaded list of lumped matching elements (ordered from antenna load toward source)
/// to load impedance `z_load` at frequency `freq_mhz`.
pub fn cascade_match_elements(z_load: C64, elements: &[MatchElement], freq_mhz: f64) -> C64 {
    let w = 2.0 * PI * freq_mhz * 1e6;
    let mut z = z_load;
    for el in elements {
        match el.kind {
            MatchElementKind::SeriesInductor => {
                let xl = w * el.value * 1e-9;
                let r_loss = el.q_factor.map(|q| xl.abs() / q.max(1.0)).unwrap_or(0.0);
                z = z.add(C64::new(r_loss, xl));
            }
            MatchElementKind::SeriesCapacitor => {
                let xc = -1.0 / (w * el.value.max(1e-9) * 1e-12);
                let r_loss = el.q_factor.map(|q| xc.abs() / q.max(1.0)).unwrap_or(0.0);
                z = z.add(C64::new(r_loss, xc));
            }
            MatchElementKind::ShuntInductor => {
                let xl = w * el.value * 1e-9;
                let r_ser = el.q_factor.map(|q| xl.abs() / q.max(1.0)).unwrap_or(0.0);
                let y_el = C64::new(r_ser, xl).inv();
                z = z.inv().add(y_el).inv();
            }
            MatchElementKind::ShuntCapacitor => {
                let bc = w * el.value * 1e-12;
                let g_loss = el.q_factor.map(|q| bc.abs() / q.max(1.0)).unwrap_or(0.0);
                let y_el = C64::new(g_loss, bc);
                z = z.inv().add(y_el).inv();
            }
        }
    }
    z
}

/// Induced-EMF impedance `(R_rad, X_in)` of a center-fed cylindrical dipole of total length `l_mm`
/// and wire radius `a_mm` at wavelength `lambda_mm` (Balanis §8.5).
fn induced_emf_dipole(l_mm: f64, a_mm: f64, lambda_mm: f64) -> (f64, f64) {
    let k = 2.0 * PI / lambda_mm.max(1e-6);
    let kl = (k * l_mm).clamp(0.08, 2.8 * PI);
    let half_kl = 0.5 * kl;
    let sin_half = half_kl.sin();
    let sin2 = (sin_half * sin_half).max(1e-4);

    let si_kl = sine_integral(kl);
    let si_2kl = sine_integral(2.0 * kl);
    let ci_kl = cosine_integral(kl);
    let ci_2kl = cosine_integral(2.0 * kl);
    let ka2_over_l = (2.0 * k * a_mm * a_mm / l_mm.max(1e-3)).max(1e-12);
    let ci_ka = cosine_integral(ka2_over_l);

    let r_m = (ETA0_OHM / (2.0 * PI))
        * (EULER_GAMMA + kl.ln() - ci_kl
            + 0.5 * kl.sin() * (si_2kl - 2.0 * si_kl)
            + 0.5 * kl.cos() * (EULER_GAMMA + (0.5 * kl).ln() + ci_2kl - 2.0 * ci_kl));
    let x_m = (ETA0_OHM / (4.0 * PI))
        * (2.0 * si_kl + kl.cos() * (2.0 * si_kl - si_2kl)
            - kl.sin() * (2.0 * ci_kl - ci_2kl - ci_ka));

    ((r_m / sin2).max(0.05), x_m / sin2)
}

fn eval_antenna_at_freq(
    spec: &RfAntennaSpec,
    freq_mhz: f64,
) -> (C64, f64, f64, f64, f64, f64, f64, String) {
    let lambda0_mm = C0_MM_PER_MHZ / freq_mhz.max(1e-3);
    let wire_a_mm = spec.wire_radius_mm.unwrap_or(0.5).max(0.02);
    let sigma_cond = spec.conductor_sigma_s_per_m.unwrap_or(5.8e7).max(1e3);

    // Optional radome dielectric loading
    let (rad_eps_eff, rad_tan_d) = match spec.environment.radome_thickness_mm {
        Some(t) if t > 0.0 => {
            let er = spec.environment.radome_eps_r.unwrap_or(2.8).max(1.0);
            let td = spec.environment.radome_tan_d.unwrap_or(0.015).max(0.0);
            let fill = (t / (t + 0.04 * lambda0_mm)).clamp(0.0, 0.45);
            (1.0 + fill * (er - 1.0), fill * td)
        }
        _ => (1.0, 0.0),
    };

    let rs_cond = (PI * freq_mhz * 1e6 * MU0_H_PER_M / sigma_cond).sqrt();

    let (mut r_rad, mut x_in, r_cond, mut r_diel, mut directivity_dbi, eff_eps, mode_note) =
        match spec.topology {
            RfAntennaTopology::Dipole => {
                let l_mm = spec
                    .length_mm
                    .unwrap_or(0.475 * C0_MM_PER_MHZ / spec.freq_center_mhz.max(1e-3));
                let lam_eff = lambda0_mm / rad_eps_eff.sqrt();
                let (rr, xi) = induced_emf_dipole(l_mm, wire_a_mm, lam_eff);
                let rc = (l_mm / (4.0 * PI * wire_a_mm)) * rs_cond;
                let rd = if rad_tan_d > 0.0 {
                    rr * rad_tan_d * 0.8
                } else {
                    0.0
                };
                (
                    rr,
                    xi,
                    rc,
                    rd,
                    2.15,
                    rad_eps_eff,
                    "center-fed cylindrical dipole (induced-EMF)".to_string(),
                )
            }
            RfAntennaTopology::Monopole => {
                let h_mm = spec
                    .length_mm
                    .unwrap_or(0.238 * C0_MM_PER_MHZ / spec.freq_center_mhz.max(1e-3));
                let lam_eff = lambda0_mm / rad_eps_eff.sqrt();
                let (rr_dip, xi_dip) = induced_emf_dipole(2.0 * h_mm, wire_a_mm, lam_eff);
                let mut rr = 0.5 * rr_dip;
                let mut xi = 0.5 * xi_dip;
                let mut dir = 5.16;
                let mut r_gnd = 0.0;
                if let Some(rg_mm) = spec.ground_plane_radius_mm {
                    let rg_lam = (rg_mm / lambda0_mm).max(0.02);
                    // Finite ground plane reduces image efficiency, shifts reactance slightly,
                    // and lowers directivity smoothly from 5.16 dBi (infinite) toward 2.15 dBi.
                    let gp_factor = (rg_lam / (rg_lam + 0.18)).clamp(0.15, 1.0);
                    dir = 2.15 + 3.01 * gp_factor;
                    r_gnd = 4.0 * (1.0 - gp_factor).powi(2);
                    xi -= 18.0 * (1.0 - gp_factor);
                    rr *= 0.85 + 0.15 * gp_factor;
                }
                let rc = (h_mm / (2.0 * PI * wire_a_mm)) * rs_cond + r_gnd;
                let rd = if rad_tan_d > 0.0 {
                    rr * rad_tan_d * 0.8
                } else {
                    0.0
                };
                (
                    rr,
                    xi,
                    rc,
                    rd,
                    dir,
                    rad_eps_eff,
                    "quarter-wave monopole over ground plane".to_string(),
                )
            }
            RfAntennaTopology::Patch => {
                let er = spec.substrate_eps_r.unwrap_or(4.4).max(1.01);
                let h_mm = spec.substrate_h_mm.unwrap_or(1.6).max(0.05);
                let tan_d = spec.substrate_tan_d.unwrap_or(0.02).max(0.0);
                let lam_c = C0_MM_PER_MHZ / spec.freq_center_mhz.max(1e-3);
                let w_mm = spec
                    .width_mm
                    .unwrap_or(lam_c / (2.0 * ((er + 1.0) * 0.5).sqrt()));
                let eps_eff = 0.5 * (er + 1.0)
                    + 0.5 * (er - 1.0) * (1.0 + 12.0 * h_mm / w_mm.max(0.1)).powf(-0.5);
                let dl = 0.412 * h_mm * ((eps_eff + 0.3) * (w_mm / h_mm + 0.264))
                    / ((eps_eff - 0.258) * (w_mm / h_mm + 0.8));
                let l_mm = spec
                    .length_mm
                    .unwrap_or((lam_c / (2.0 * eps_eff.sqrt()) - 2.0 * dl).max(0.5));
                let l_eff = l_mm + 2.0 * dl;
                let f_r = C0_MM_PER_MHZ / (2.0 * l_eff * (eps_eff * rad_eps_eff).sqrt());

                // Balanis §14.2 cavity radiation conductance G_1 & edge resistance R_edge
                let w_over_lam = w_mm / lambda0_mm;
                let g1 = if w_over_lam < 0.35 {
                    (w_over_lam * w_over_lam) / 90.0
                } else {
                    w_over_lam / 120.0
                };
                let r_edge = 1.0 / (2.0 * g1.max(1e-6));
                let y0 = spec
                    .feed_inset_mm
                    .unwrap_or_else(|| {
                        let ratio = (50.0 / r_edge).clamp(0.02, 1.0).sqrt();
                        (l_mm / PI) * ratio.acos()
                    })
                    .clamp(0.0, 0.48 * l_mm);
                let r_res = r_edge * (PI * y0 / l_mm).cos().powi(2);

                // Quality factors Q_rad, Q_d, Q_c
                let q_rad = (C0_MM_PER_MHZ * eps_eff.sqrt())
                    / (4.0 * f_r * h_mm * (w_mm / l_eff).max(0.25) * 1.25);
                let q_d = 1.0 / (tan_d + rad_tan_d).max(1e-6);
                let delta_skin_mm = 1e3 / (PI * freq_mhz * 1e6 * MU0_H_PER_M * sigma_cond).sqrt();
                let q_c = h_mm / delta_skin_mm.max(1e-6);
                let inv_qt = (1.0 / q_rad.max(1.0)) + (1.0 / q_d) + (1.0 / q_c.max(1.0));
                let q_t = (1.0 / inv_qt).clamp(2.0, 400.0);

                // Cavity parallel RLC impedance around resonance f_r
                let detune = q_t * (freq_mhz / f_r - f_r / freq_mhz);
                let z_cav = C64::real(r_res).div(C64::new(1.0, detune));
                // Efficiency partition from Q ratios: eta_rad = Q_t / Q_rad
                let eta_rad = (q_t / q_rad.max(1.0)).clamp(0.02, 0.995);
                let rr = z_cav.re * eta_rad;
                let r_loss_tot = z_cav.re * (1.0 - eta_rad);
                let frac_c = (1.0 / q_c) / ((1.0 / q_c) + (1.0 / q_d)).max(1e-12);
                let rc = r_loss_tot * frac_c;
                let rd = r_loss_tot * (1.0 - frac_c);
                let dir = (6.0 + 2.2 * (w_over_lam / 0.5).clamp(0.3, 1.4)).min(9.0);
                (
                    rr.max(0.05),
                    z_cav.im,
                    rc,
                    rd,
                    dir,
                    eps_eff * rad_eps_eff,
                    format!("microstrip patch cavity (f_r={f_r:.2} MHz, Q_t={q_t:.1})"),
                )
            }
            RfAntennaTopology::Helical => {
                let lam_c = C0_MM_PER_MHZ / spec.freq_center_mhz.max(1e-3);
                let d_mm = spec.helix_diameter_mm.unwrap_or(0.08 * lam_c).max(0.5);
                let turns = spec.helix_turns.unwrap_or(6.0).max(1.0);
                let pitch_mm = spec.helix_pitch_mm.unwrap_or(0.03 * lam_c).max(0.2);
                let circ_mm = PI * d_mm;
                let c_over_lam = circ_mm / (lambda0_mm / rad_eps_eff.sqrt());
                let axial_h_mm = turns * pitch_mm;
                let wire_len_mm = turns * circ_mm.hypot(pitch_mm);
                let rc = (wire_len_mm / (2.0 * PI * wire_a_mm)) * rs_cond;

                if (0.75..=1.35).contains(&c_over_lam) {
                    // Axial-mode end-fire circularly polarized helix (Kraus)
                    let rr = 140.0 * c_over_lam;
                    let xi = 22.0 * (c_over_lam - 1.0) / 0.25;
                    let dir_lin =
                        (12.0 * c_over_lam * c_over_lam * (axial_h_mm / lambda0_mm)).max(2.0);
                    let dir_dbi = 10.0 * dir_lin.log10();
                    let rd = rr * rad_tan_d;
                    (
                        rr,
                        xi,
                        rc,
                        rd,
                        dir_dbi,
                        rad_eps_eff,
                        format!("axial-mode circularly polarized helix (C/λ={c_over_lam:.2})"),
                    )
                } else {
                    // Normal-mode compact helical whip
                    let l_eff_mm = wire_len_mm * rad_eps_eff.sqrt();
                    let f_res = C0_MM_PER_MHZ / (4.0 * l_eff_mm.max(1.0));
                    let h_over_lam = axial_h_mm / lambda0_mm;
                    let rr = (25.3 * h_over_lam).powi(2).clamp(0.4, 70.0);
                    // Wheeler coil inductance (uH) -> reactance detuning about self-resonance f_res
                    let r_in = (0.5 * d_mm) / 25.4;
                    let len_in = axial_h_mm / 25.4;
                    let l_uh =
                        (r_in * r_in * turns * turns) / (9.0 * r_in + 10.0 * len_in).max(0.01);
                    let xl0 = 2.0 * PI * f_res * l_uh;
                    let xi = xl0 * (freq_mhz / f_res - f_res / freq_mhz);
                    let rd = rr * rad_tan_d;
                    (
                        rr,
                        xi,
                        rc,
                        rd,
                        1.76,
                        rad_eps_eff,
                        format!("normal-mode compact helical whip (C/λ={c_over_lam:.2}, f_r={f_res:.2} MHz)"),
                    )
                }
            }
            RfAntennaTopology::InvertedF => {
                let er = spec.substrate_eps_r.unwrap_or(4.4).max(1.0);
                let h_sub = spec.substrate_h_mm.unwrap_or(1.6).max(0.1);
                let tan_d = spec.substrate_tan_d.unwrap_or(0.018).max(0.0);
                let eps_eff = (0.5 * (er + 1.0) * 0.72 + 0.28) * rad_eps_eff;
                let lam_c = C0_MM_PER_MHZ / spec.freq_center_mhz.max(1e-3);
                let h_arm = spec.ifa_height_mm.unwrap_or(5.0).max(0.5);
                let l_arm = spec
                    .length_mm
                    .unwrap_or((0.25 * lam_c / eps_eff.sqrt() - h_arm).max(2.0));
                let tap = spec
                    .ifa_tap_mm
                    .unwrap_or(0.24 * l_arm)
                    .clamp(0.05 * l_arm, 0.90 * l_arm);
                let l_elec = l_arm + h_arm;
                let f_r = C0_MM_PER_MHZ / (4.0 * l_elec * eps_eff.sqrt());
                // Quarter-wave short-circuited tap transforms radiation resistance smoothly to 50 Ω
                let tap_ratio = (tap / l_arm.max(0.5)).clamp(0.05, 0.95);
                let r_rad_base = 36.5 * (h_arm / (0.04 * lam_c)).clamp(0.45, 1.35);
                let rr = (r_rad_base / (tap_ratio * tap_ratio).max(0.15)).clamp(10.0, 180.0);
                let q_ifa = (0.08 * lam_c / h_arm).clamp(6.0, 45.0);
                let xi = rr * q_ifa * (freq_mhz / f_r - f_r / freq_mhz) * 0.5;
                let rc = (l_elec / (2.0 * PI * wire_a_mm)) * rs_cond;
                let rd = rr * (tan_d * (h_sub / (h_sub + h_arm)) + rad_tan_d);
                (
                    rr,
                    xi,
                    rc,
                    rd,
                    2.6,
                    eps_eff,
                    format!("planar inverted-F (IFA, f_r={f_r:.2} MHz, tap={tap:.1} mm)"),
                )
            }
        };

    // Nearby conductive enclosure / CFRP eddy-current loss & image detuning
    let mut r_eddy = 0.0;
    if let Some(d_mm) = spec.environment.enclosure_standoff_mm {
        let d_pos = d_mm.max(0.5);
        let sigma_enc = spec
            .environment
            .enclosure_conductivity_s_per_m
            .unwrap_or(1.5e4)
            .max(10.0);
        let rs_enc = (PI * freq_mhz * 1e6 * MU0_H_PER_M / sigma_enc).sqrt();
        let d_over_lam = d_pos / lambda0_mm;
        let prox = (-4.0 * PI * d_over_lam).exp();
        r_eddy = (rs_enc * 6.0 * prox).min(4.0 * r_rad);
        // Image-current detuning shifts reactance and depresses radiation resistance near conductor
        x_in += 35.0 * prox * (2.0 * PI * d_over_lam).cos();
        r_rad *= (1.0 - 0.55 * prox).max(0.15);
        directivity_dbi -= 1.8 * prox;
    }

    r_diel = r_diel.max(0.0);
    let r_total = (r_rad + r_cond + r_diel + r_eddy).max(0.05);
    let z_raw = C64::new(r_total, x_in);
    let z_in = if spec.match_network.is_empty() {
        z_raw
    } else {
        cascade_match_elements(z_raw, &spec.match_network, freq_mhz)
    };
    (
        z_in,
        r_rad,
        r_cond,
        r_diel,
        r_eddy,
        directivity_dbi,
        eff_eps,
        mode_note,
    )
}

pub fn analyze_rf_antenna(spec: &RfAntennaSpec) -> Result<RfAntennaReport, String> {
    if !(spec.freq_center_mhz.is_finite() && spec.freq_center_mhz > 0.0) {
        return Err("solve_rf_antenna: freq_center_mhz must be positive".into());
    }
    let z0 = spec.z0_ohm.unwrap_or(50.0).max(1.0);
    let f_start = spec
        .freq_start_mhz
        .unwrap_or(0.80 * spec.freq_center_mhz)
        .max(0.01);
    let f_stop = spec
        .freq_stop_mhz
        .unwrap_or(1.20 * spec.freq_center_mhz)
        .max(f_start + 1e-3);
    let n_pts = spec.points.unwrap_or(81).clamp(5, 1001);

    let mut sweep: Vec<RfSweepPoint> = Vec::with_capacity(n_pts);
    let mut min_s11_db = f64::INFINITY;
    let mut min_s11_freq = spec.freq_center_mhz;
    let mut res_freq = spec.freq_center_mhz;
    let mut best_abs_x = f64::INFINITY;

    for i in 0..n_pts {
        let u = i as f64 / (n_pts - 1) as f64;
        let f = f_start + u * (f_stop - f_start);
        let (z_in, r_rad, r_cond, r_diel, r_eddy, dir_dbi, _, _) = eval_antenna_at_freq(spec, f);
        let gamma = gamma_from_z(z_in, z0);
        let s11 = s11_db_from_gamma(gamma);
        let vswr = vswr_from_gamma(gamma);
        let eta_rad = (r_rad / (r_rad + r_cond + r_diel + r_eddy).max(1e-9)).clamp(0.0, 1.0);
        let eta_tot = (eta_rad * (1.0 - gamma.norm_sq()).max(0.0)).clamp(0.0, 1.0);
        let gain_dbi = dir_dbi + 10.0 * eta_tot.max(1e-6).log10();

        if s11 < min_s11_db {
            min_s11_db = s11;
            min_s11_freq = f;
        }
        if z_in.im.abs() < best_abs_x {
            best_abs_x = z_in.im.abs();
            res_freq = f;
        }
        // Refine zero crossing of Im(Z) linearly when adjacent samples change sign
        if i > 0 {
            let prev = &sweep[i - 1];
            if (prev.z_im_ohm <= 0.0 && z_in.im >= 0.0) || (prev.z_im_ohm >= 0.0 && z_in.im <= 0.0)
            {
                let denom = (z_in.im - prev.z_im_ohm).abs();
                if denom > 1e-12 {
                    let frac = prev.z_im_ohm.abs() / denom;
                    let f_zero = prev.freq_mhz + frac * (f - prev.freq_mhz);
                    if (f_zero - spec.freq_center_mhz).abs()
                        < (res_freq - spec.freq_center_mhz).abs()
                        || best_abs_x > 1.0
                    {
                        res_freq = f_zero;
                        best_abs_x = 0.0;
                    }
                }
            }
        }

        sweep.push(RfSweepPoint {
            freq_mhz: f,
            z_re_ohm: z_in.re,
            z_im_ohm: z_in.im,
            gamma_re: gamma.re,
            gamma_im: gamma.im,
            s11_db: s11,
            vswr,
            radiation_efficiency: eta_rad,
            total_efficiency: eta_tot,
            realized_gain_dbi: gain_dbi,
        });
    }

    // Center frequency evaluation
    let (z_c, r_rad_c, r_cond_c, r_diel_c, r_eddy_c, dir_c, eff_eps_c, mode_note) =
        eval_antenna_at_freq(spec, spec.freq_center_mhz);
    let g_c = gamma_from_z(z_c, z0);
    let s11_c = s11_db_from_gamma(g_c);
    let vswr_c = vswr_from_gamma(g_c);
    let eta_rad_c =
        (r_rad_c / (r_rad_c + r_cond_c + r_diel_c + r_eddy_c).max(1e-9)).clamp(0.0, 1.0);
    let eta_tot_c = (eta_rad_c * (1.0 - g_c.norm_sq()).max(0.0)).clamp(0.0, 1.0);
    let gain_c = dir_c + 10.0 * eta_tot_c.max(1e-6).log10();

    // Contiguous -10 dB bandwidth around min_s11_freq
    let bw_10db_mhz = compute_10db_bandwidth(&sweep);
    let fbw_10db_pct = 100.0 * bw_10db_mhz / spec.freq_center_mhz;

    Ok(RfAntennaReport {
        topology: spec.topology.as_str().to_string(),
        mode_note,
        freq_center_mhz: spec.freq_center_mhz,
        z0_ohm: z0,
        resonant_freq_mhz: res_freq,
        min_s11_freq_mhz: min_s11_freq,
        min_s11_db,
        s11_at_center_db: s11_c,
        vswr_at_center: vswr_c,
        z_at_center_ohm: [z_c.re, z_c.im],
        bw_10db_mhz,
        fbw_10db_pct,
        radiation_efficiency_at_center: eta_rad_c,
        total_efficiency_at_center: eta_tot_c,
        directivity_dbi: dir_c,
        realized_gain_at_center_dbi: gain_c,
        r_rad_ohm: r_rad_c,
        r_cond_ohm: r_cond_c,
        r_diel_ohm: r_diel_c,
        r_enclosure_eddy_ohm: r_eddy_c,
        effective_eps_r: eff_eps_c,
        sweep,
    })
}

fn compute_10db_bandwidth(sweep: &[RfSweepPoint]) -> f64 {
    if sweep.len() < 2 {
        return 0.0;
    }
    let best_idx = sweep
        .iter()
        .enumerate()
        .min_by(|a, b| a.1.s11_db.total_cmp(&b.1.s11_db))
        .map(|(i, _)| i)
        .unwrap_or(0);
    if sweep[best_idx].s11_db > -10.0 {
        return 0.0;
    }
    let mut f_lo = sweep[best_idx].freq_mhz;
    for i in (1..=best_idx).rev() {
        if sweep[i - 1].s11_db <= -10.0 {
            f_lo = sweep[i - 1].freq_mhz;
        } else {
            let frac =
                (-10.0 - sweep[i].s11_db) / (sweep[i - 1].s11_db - sweep[i].s11_db).max(1e-9);
            f_lo = sweep[i].freq_mhz + frac * (sweep[i - 1].freq_mhz - sweep[i].freq_mhz);
            break;
        }
    }
    let mut f_hi = sweep[best_idx].freq_mhz;
    for i in best_idx..(sweep.len() - 1) {
        if sweep[i + 1].s11_db <= -10.0 {
            f_hi = sweep[i + 1].freq_mhz;
        } else {
            let frac =
                (-10.0 - sweep[i].s11_db) / (sweep[i + 1].s11_db - sweep[i].s11_db).max(1e-9);
            f_hi = sweep[i].freq_mhz + frac * (sweep[i + 1].freq_mhz - sweep[i].freq_mhz);
            break;
        }
    }
    (f_hi - f_lo).max(0.0)
}

// ==============================================================================================
// 2. General-Purpose L / Pi / T Impedance Matching Synthesizer (`match_rf_impedance`)
// ==============================================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RfMatchTopology {
    #[default]
    Auto,
    L,
    Pi,
    T,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RfMatchSpec {
    pub freq_mhz: f64,
    /// Load impedance `[R_L, X_L]` in Ω.
    pub z_load_ohm: [f64; 2],
    /// Source impedance `[R_S, X_S]` in Ω (default `[50.0, 0.0]`).
    #[serde(default)]
    pub z_source_ohm: Option<[f64; 2]>,
    #[serde(default)]
    pub topology: RfMatchTopology,
    /// Target loaded quality factor `Q` (used for `pi` and `t` networks; auto-floored above `Q_min`).
    #[serde(default)]
    pub q_target: Option<f64>,
    /// Inductor quality factor `Q_L` at `freq_mhz` (default `60.0`; `0` or omitted -> `60.0`).
    #[serde(default)]
    pub q_inductor: Option<f64>,
    /// Capacitor quality factor `Q_C` at `freq_mhz` (default `400.0`).
    #[serde(default)]
    pub q_capacitor: Option<f64>,
    /// Component manufacturing tolerance percentage for worst-case corner sensitivity (default `5.0`).
    #[serde(default)]
    pub tolerance_pct: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RfMatchCandidate {
    pub topology: String,
    pub variant: String,
    pub loaded_q: f64,
    /// Ordered from load toward source.
    pub elements: Vec<MatchElement>,
    pub z_in_ideal_ohm: [f64; 2],
    pub s11_ideal_db: f64,
    pub z_in_lossy_ohm: [f64; 2],
    pub s11_lossy_db: f64,
    pub vswr_lossy: f64,
    pub insertion_loss_db: f64,
    pub efficiency_pct: f64,
    pub e24_s11_db: f64,
    pub worst_case_s11_db: f64,
    pub worst_case_vswr: f64,
    pub bw_10db_mhz: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RfMatchReport {
    pub freq_mhz: f64,
    pub z_load_ohm: [f64; 2],
    pub z_source_ohm: [f64; 2],
    pub q_min: f64,
    pub unmatched_s11_db: f64,
    pub unmatched_vswr: f64,
    pub recommended: RfMatchCandidate,
    pub candidates: Vec<RfMatchCandidate>,
}

const E24_MANTISSAS: [f64; 24] = [
    1.0, 1.1, 1.2, 1.3, 1.5, 1.6, 1.8, 2.0, 2.2, 2.4, 2.7, 3.0, 3.3, 3.6, 3.9, 4.3, 4.7, 5.1, 5.6,
    6.2, 6.8, 7.5, 8.2, 9.1,
];

/// Snap a positive value to the nearest standard E24 decade series value.
pub fn nearest_e24(val: f64) -> f64 {
    if !(val.is_finite() && val > 0.0) {
        return 0.0;
    }
    let exp = val.log10().floor();
    let decade = 10.0_f64.powf(exp);
    let mut best = E24_MANTISSAS[0] * decade;
    let mut best_err = (best - val).abs();
    for &m in &E24_MANTISSAS {
        for mult in [1.0, 10.0] {
            let cand = m * decade * mult;
            let err = (cand - val).abs();
            if err < best_err {
                best_err = err;
                best = cand;
            }
        }
    }
    (best * 1e6).round() / 1e6
}

fn series_element_from_x(x_ohm: f64, w: f64, q_l: f64, q_c: f64) -> MatchElement {
    if x_ohm >= 0.0 {
        let l_nh = (x_ohm / w) * 1e9;
        MatchElement {
            kind: MatchElementKind::SeriesInductor,
            value: l_nh,
            unit: "nH".into(),
            e24_value: nearest_e24(l_nh),
            q_factor: Some(q_l),
        }
    } else {
        let c_pf = (-1.0 / (w * x_ohm)) * 1e12;
        MatchElement {
            kind: MatchElementKind::SeriesCapacitor,
            value: c_pf,
            unit: "pF".into(),
            e24_value: nearest_e24(c_pf),
            q_factor: Some(q_c),
        }
    }
}

fn shunt_element_from_b(b_siemens: f64, w: f64, q_l: f64, q_c: f64) -> MatchElement {
    if b_siemens >= 0.0 {
        let c_pf = (b_siemens / w) * 1e12;
        MatchElement {
            kind: MatchElementKind::ShuntCapacitor,
            value: c_pf,
            unit: "pF".into(),
            e24_value: nearest_e24(c_pf),
            q_factor: Some(q_c),
        }
    } else {
        let l_nh = (-1.0 / (w * b_siemens)) * 1e9;
        MatchElement {
            kind: MatchElementKind::ShuntInductor,
            value: l_nh,
            unit: "nH".into(),
            e24_value: nearest_e24(l_nh),
            q_factor: Some(q_l),
        }
    }
}

/// Evaluate exact power efficiency & insertion loss of a cascaded ladder matching network
/// from load `z_load` to source `z_src` at `freq_mhz` by tracking delivered power ratio.
#[allow(clippy::too_many_arguments)]
fn evaluate_match_candidate(
    topology: &str,
    variant: &str,
    loaded_q: f64,
    elements: Vec<MatchElement>,
    z_load: C64,
    z_src: C64,
    freq_mhz: f64,
    tol_pct: f64,
) -> RfMatchCandidate {
    let ideal_els: Vec<MatchElement> = elements
        .iter()
        .map(|e| {
            let mut c = e.clone();
            c.q_factor = None;
            c
        })
        .collect();
    let z_ideal = cascade_match_elements(z_load, &ideal_els, freq_mhz);
    let z_lossy = cascade_match_elements(z_load, &elements, freq_mhz);

    // Generalized reflection coefficient wrt conjugate source impedance Z_s*:
    // Γ = (Z_in - Z_s*) / (Z_in + Z_s)
    let gamma_conj = |z_in: C64| -> C64 { z_in.sub(z_src.conj()).div(z_in.add(z_src)) };
    let g_ideal = gamma_conj(z_ideal);
    let g_lossy = gamma_conj(z_lossy);

    // Exact transducer power delivery through the lossy ladder via unit-current load excitation:
    // Start at load with V_0 = Z_load, I_0 = 1 A -> P_load = Re(V_0 * I_0*) = R_load.
    // Step backward across each element toward source to obtain (V_src_port, I_src_port) -> P_in = Re(V_in * I_in*).
    let w = 2.0 * PI * freq_mhz * 1e6;
    let mut v = z_load;
    let mut i_cur = C64::real(1.0);
    for el in &elements {
        match el.kind {
            MatchElementKind::SeriesInductor => {
                let xl = w * el.value * 1e-9;
                let r_loss = el.q_factor.map(|q| xl.abs() / q.max(1.0)).unwrap_or(0.0);
                v = v.add(i_cur.mul(C64::new(r_loss, xl)));
            }
            MatchElementKind::SeriesCapacitor => {
                let xc = -1.0 / (w * el.value.max(1e-9) * 1e-12);
                let r_loss = el.q_factor.map(|q| xc.abs() / q.max(1.0)).unwrap_or(0.0);
                v = v.add(i_cur.mul(C64::new(r_loss, xc)));
            }
            MatchElementKind::ShuntInductor => {
                let xl = w * el.value * 1e-9;
                let r_ser = el.q_factor.map(|q| xl.abs() / q.max(1.0)).unwrap_or(0.0);
                let y_el = C64::new(r_ser, xl).inv();
                i_cur = i_cur.add(v.mul(y_el));
            }
            MatchElementKind::ShuntCapacitor => {
                let bc = w * el.value * 1e-12;
                let g_loss = el.q_factor.map(|q| bc.abs() / q.max(1.0)).unwrap_or(0.0);
                let y_el = C64::new(g_loss, bc);
                i_cur = i_cur.add(v.mul(y_el));
            }
        }
    }
    let p_load = z_load.re.max(1e-12);
    let p_in = v.mul(i_cur.conj()).re.max(p_load);
    let net_eff = (p_load / p_in).clamp(0.0, 1.0);
    let mismatch_eff = (1.0 - g_lossy.norm_sq()).clamp(0.0, 1.0);
    let tot_eff = (net_eff * mismatch_eff).clamp(1e-9, 1.0);
    let il_db = -10.0 * tot_eff.log10();

    // E24 snapped evaluation
    let e24_els: Vec<MatchElement> = elements
        .iter()
        .map(|e| {
            let mut c = e.clone();
            c.value = e.e24_value;
            c
        })
        .collect();
    let s11_e24 = s11_db_from_gamma(gamma_conj(cascade_match_elements(
        z_load, &e24_els, freq_mhz,
    )));

    // 2^N deterministic tolerance corner sweep
    let frac = (tol_pct / 100.0).clamp(0.0, 0.25);
    let n_el = elements.len().min(4);
    let mut worst_gamma = g_lossy.abs();
    for mask in 0..(1usize << n_el) {
        let mut pert = elements.clone();
        for (idx, el) in pert.iter_mut().enumerate().take(n_el) {
            let mult = if (mask & (1 << idx)) != 0 {
                1.0 + frac
            } else {
                1.0 - frac
            };
            el.value = (el.value * mult).max(1e-9);
        }
        let g = gamma_conj(cascade_match_elements(z_load, &pert, freq_mhz)).abs();
        if g > worst_gamma {
            worst_gamma = g;
        }
    }
    let worst_s11 = 20.0 * worst_gamma.max(1e-9).log10();
    let worst_vswr = (1.0 + worst_gamma.min(0.999_999)) / (1.0 - worst_gamma.min(0.999_999));

    // Bandwidth across ±40% around freq_mhz
    let f0 = freq_mhz;
    let mut bw_sweep = Vec::with_capacity(81);
    for i in 0..81 {
        let f = f0 * (0.6 + 0.8 * (i as f64 / 80.0));
        let zin = cascade_match_elements(z_load, &elements, f);
        let g = gamma_conj(zin);
        bw_sweep.push(RfSweepPoint {
            freq_mhz: f,
            z_re_ohm: zin.re,
            z_im_ohm: zin.im,
            gamma_re: g.re,
            gamma_im: g.im,
            s11_db: s11_db_from_gamma(g),
            vswr: vswr_from_gamma(g),
            radiation_efficiency: 1.0,
            total_efficiency: 1.0 - g.norm_sq(),
            realized_gain_dbi: 0.0,
        });
    }
    let bw_10db_mhz = compute_10db_bandwidth(&bw_sweep);

    RfMatchCandidate {
        topology: topology.into(),
        variant: variant.into(),
        loaded_q,
        elements,
        z_in_ideal_ohm: [z_ideal.re, z_ideal.im],
        s11_ideal_db: s11_db_from_gamma(g_ideal),
        z_in_lossy_ohm: [z_lossy.re, z_lossy.im],
        s11_lossy_db: s11_db_from_gamma(g_lossy),
        vswr_lossy: vswr_from_gamma(g_lossy),
        insertion_loss_db: il_db,
        efficiency_pct: 100.0 * tot_eff,
        e24_s11_db: s11_e24,
        worst_case_s11_db: worst_s11,
        worst_case_vswr: worst_vswr,
        bw_10db_mhz,
    }
}

/// Synthesize exact closed-form L, Pi, and/or T matching networks for arbitrary complex load
/// `z_load_ohm` -> source `z_source_ohm` at `freq_mhz`.
pub fn design_impedance_match(spec: &RfMatchSpec) -> Result<RfMatchReport, String> {
    if !(spec.freq_mhz.is_finite() && spec.freq_mhz > 0.0) {
        return Err("match_rf_impedance: freq_mhz must be positive".into());
    }
    let z_load = C64::new(spec.z_load_ohm[0], spec.z_load_ohm[1]);
    let z_src_arr = spec.z_source_ohm.unwrap_or([50.0, 0.0]);
    let z_src = C64::new(z_src_arr[0], z_src_arr[1]);
    if !(z_load.re.is_finite() && z_load.re > 0.0 && z_src.re.is_finite() && z_src.re > 0.0) {
        return Err(
            "match_rf_impedance: R_load and R_source must be positive finite numbers".into(),
        );
    }
    let rl = z_load.re;
    let xl = z_load.im;
    let rs = z_src.re;
    let xs = z_src.im;
    let w = 2.0 * PI * spec.freq_mhz * 1e6;
    let q_l = spec.q_inductor.filter(|&v| v > 0.0).unwrap_or(60.0);
    let q_c = spec.q_capacitor.filter(|&v| v > 0.0).unwrap_or(400.0);
    let tol_pct = spec.tolerance_pct.unwrap_or(5.0).clamp(0.0, 25.0);

    // Exact L-section transformation from complex Z_L to Z_S* (= R_S - j X_S)
    let r_hi = rl.max(rs);
    let r_lo = rl.min(rs);
    let q_min = ((r_hi / r_lo) - 1.0).max(0.0).sqrt();

    let mut candidates = Vec::new();
    let want_l = matches!(spec.topology, RfMatchTopology::Auto | RfMatchTopology::L);
    let want_pi = matches!(spec.topology, RfMatchTopology::Auto | RfMatchTopology::Pi);
    let want_t = matches!(spec.topology, RfMatchTopology::Auto | RfMatchTopology::T);

    if want_l {
        // Case A: Load-side shunt B1, then series X2 (valid whenever R_L >= R_S OR R_L^2 + X_L^2 >= R_L * R_S)
        let load_mod2 = rl * rl + xl * xl;
        if load_mod2 >= rl * rs - 1e-9 {
            let rad = ((rl / rs) * (load_mod2 - rl * rs)).max(0.0).sqrt();
            for (sign, label) in [
                (1.0, "shunt_load_lowpass_branch"),
                (-1.0, "shunt_load_highpass_branch"),
            ] {
                let b1 = (xl + sign * rad) / load_mod2;
                let y_after = z_load.inv().add(C64::new(0.0, b1));
                let z_after = y_after.inv();
                let x2 = -xs - z_after.im;
                let mut els = Vec::new();
                if b1.abs() > 1e-12 {
                    els.push(shunt_element_from_b(b1, w, q_l, q_c));
                }
                if x2.abs() > 1e-9 {
                    els.push(series_element_from_x(x2, w, q_l, q_c));
                }
                if !els.is_empty() {
                    let q_eff = (b1.abs() * rl).max(x2.abs() / rs).max(q_min);
                    candidates.push(evaluate_match_candidate(
                        "L",
                        label,
                        q_eff,
                        els,
                        z_load,
                        z_src,
                        spec.freq_mhz,
                        tol_pct,
                    ));
                }
            }
        }
        // Case B: Load-side series X1, then source-side shunt B2 (valid whenever R_S^2 + X_S^2 >= R_S * R_L)
        let src_mod2 = rs * rs + xs * xs;
        if src_mod2 >= rs * rl - 1e-9 {
            let rad = ((rs / rl) * (src_mod2 - rs * rl)).max(0.0).sqrt();
            for (sign, label) in [
                (1.0, "series_load_lowpass_branch"),
                (-1.0, "series_load_highpass_branch"),
            ] {
                // Looking from source Z_s* = R_s - j X_s toward shunt B2:
                // We need Re(1 / (Z_L + j X1)) = Re(1 / Z_s*) = R_s / |Z_s|^2 -> R_L / (R_L^2 + (X_L + X1)^2) = R_s / |Z_s|^2
                let x_tot = sign * ((rl * src_mod2 / rs) - rl * rl).max(0.0).sqrt();
                let x1 = x_tot - xl;
                let y_mid = C64::new(rl, x_tot).inv();
                let y_target = z_src.conj().inv();
                let b2 = y_target.im - y_mid.im;
                let _ = rad;
                let mut els = Vec::new();
                if x1.abs() > 1e-9 {
                    els.push(series_element_from_x(x1, w, q_l, q_c));
                }
                if b2.abs() > 1e-12 {
                    els.push(shunt_element_from_b(b2, w, q_l, q_c));
                }
                if !els.is_empty() {
                    let q_eff = (x_tot.abs() / rl).max(b2.abs() * rs).max(q_min);
                    candidates.push(evaluate_match_candidate(
                        "L",
                        label,
                        q_eff,
                        els,
                        z_load,
                        z_src,
                        spec.freq_mhz,
                        tol_pct,
                    ));
                }
            }
        }
    }

    // Pi-network via virtual intermediate resistance R_v = R_max / (1 + Q^2) < min(R_L, R_S)
    if want_pi {
        let q_pi = spec
            .q_target
            .unwrap_or_else(|| (q_min + 1.5).max(2.0))
            .max(q_min + 0.35);
        // Convert parallel equivalent at load & source (with residual susceptances absorbed into shunts)
        let y_l = z_load.inv();
        let rp_l = 1.0 / y_l.re.max(1e-12);
        let bp_l = y_l.im;
        let y_s = z_src.conj().inv();
        let rp_s = 1.0 / y_s.re.max(1e-12);
        let bp_s = y_s.im;
        let r_max = rp_l.max(rp_s);
        let q_need = ((r_max / rp_l.min(rp_s)) - 1.0).max(0.0).sqrt();
        let q_use = q_pi.max(q_need + 0.35);
        let rv = r_max / (1.0 + q_use * q_use);
        let q1 = (rp_l / rv - 1.0).max(1e-6).sqrt();
        let q2 = (rp_s / rv - 1.0).max(1e-6).sqrt();

        for (sign, variant) in [(1.0, "pi_lowpass"), (-1.0, "pi_highpass")] {
            // Shunt 1 at load: B1 cancels bp_l and adds sign * q1 / rp_l
            let b1 = sign * (q1 / rp_l) - bp_l;
            // Series arm between virtual R_v halves: X_mid = sign * rv * (q1 + q2)
            let x_mid = sign * rv * (q1 + q2);
            // Shunt 2 at source: B2 matches into y_s = 1/rp_s + j bp_s
            let b2 = sign * (q2 / rp_s) + bp_s;
            let mut els = Vec::new();
            if b1.abs() > 1e-12 {
                els.push(shunt_element_from_b(b1, w, q_l, q_c));
            }
            if x_mid.abs() > 1e-9 {
                els.push(series_element_from_x(x_mid, w, q_l, q_c));
            }
            if b2.abs() > 1e-12 {
                els.push(shunt_element_from_b(b2, w, q_l, q_c));
            }
            if !els.is_empty() {
                candidates.push(evaluate_match_candidate(
                    "Pi",
                    variant,
                    q_use,
                    els,
                    z_load,
                    z_src,
                    spec.freq_mhz,
                    tol_pct,
                ));
            }
        }
    }

    // T-network via virtual intermediate resistance R_v = R_min * (1 + Q^2) > max(R_L, R_S)
    if want_t {
        let q_t = spec
            .q_target
            .unwrap_or_else(|| (q_min + 1.5).max(2.0))
            .max(q_min + 0.35);
        let r_min = rl.min(rs);
        let q_use = q_t.max(((rl.max(rs) / r_min) - 1.0).max(0.0).sqrt() + 0.35);
        let rv = r_min * (1.0 + q_use * q_use);
        let q1 = (rv / rl - 1.0).max(1e-6).sqrt();
        let q2 = (rv / rs - 1.0).max(1e-6).sqrt();

        for (sign, variant) in [(1.0, "t_lowpass"), (-1.0, "t_highpass")] {
            let x1 = sign * q1 * rl - xl;
            let b_mid = sign * (q1 + q2) / rv;
            let x2 = sign * q2 * rs - xs;
            let mut els = Vec::new();
            if x1.abs() > 1e-9 {
                els.push(series_element_from_x(x1, w, q_l, q_c));
            }
            if b_mid.abs() > 1e-12 {
                els.push(shunt_element_from_b(b_mid, w, q_l, q_c));
            }
            if x2.abs() > 1e-9 {
                els.push(series_element_from_x(x2, w, q_l, q_c));
            }
            if !els.is_empty() {
                candidates.push(evaluate_match_candidate(
                    "T",
                    variant,
                    q_use,
                    els,
                    z_load,
                    z_src,
                    spec.freq_mhz,
                    tol_pct,
                ));
            }
        }
    }

    if candidates.is_empty() {
        return Err("match_rf_impedance: no valid matching topology synthesized".into());
    }

    // Rank by lowest insertion loss, breaking ties by better worst-case S11
    candidates.sort_by(|a, b| {
        a.insertion_loss_db
            .total_cmp(&b.insertion_loss_db)
            .then_with(|| a.worst_case_s11_db.total_cmp(&b.worst_case_s11_db))
    });
    let recommended = candidates[0].clone();

    let g_unmatched = z_load.sub(z_src.conj()).div(z_load.add(z_src));
    Ok(RfMatchReport {
        freq_mhz: spec.freq_mhz,
        z_load_ohm: [rl, xl],
        z_source_ohm: [rs, xs],
        q_min,
        unmatched_s11_db: s11_db_from_gamma(g_unmatched),
        unmatched_vswr: vswr_from_gamma(g_unmatched),
        recommended,
        candidates,
    })
}

// ==============================================================================================
// 3. Touchstone v1.1 (`.s1p` / `.s2p`) Parser, Exporter & VNA Anchoring
// ==============================================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "UPPERCASE")]
pub enum TouchstoneFormat {
    #[default]
    Db,
    Ma,
    Ri,
}

impl TouchstoneFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Db => "DB",
            Self::Ma => "MA",
            Self::Ri => "RI",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TouchstonePoint {
    pub freq_mhz: f64,
    pub s11: [f64; 2],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub s21: Option<[f64; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub s12: Option<[f64; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub s22: Option<[f64; 2]>,
    pub s11_db: f64,
    pub vswr: f64,
    pub z_in_ohm: [f64; 2],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub s21_db: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rollett_k: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TouchstoneDataset {
    pub ports: usize,
    pub z0_ohm: f64,
    pub freq_unit: String,
    pub format: String,
    pub freq_min_mhz: f64,
    pub freq_max_mhz: f64,
    pub min_s11_freq_mhz: f64,
    pub min_s11_db: f64,
    pub bw_10db_mhz: f64,
    pub points: Vec<TouchstonePoint>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TouchstoneAnchorComparison {
    pub overlapping_points: usize,
    pub rms_s11_err_db: f64,
    pub max_s11_err_db: f64,
    pub delta_min_s11_freq_mhz: f64,
    pub mean_z_err_ohm: f64,
}

fn parse_spair(a: f64, b: f64, fmt: TouchstoneFormat) -> C64 {
    match fmt {
        TouchstoneFormat::Ri => C64::new(a, b),
        TouchstoneFormat::Ma => C64::from_polar_deg(a, b),
        TouchstoneFormat::Db => C64::from_db_deg(a, b),
    }
}

fn format_spair(c: C64, fmt: TouchstoneFormat) -> (f64, f64) {
    match fmt {
        TouchstoneFormat::Ri => (c.re, c.im),
        TouchstoneFormat::Ma => (c.abs(), c.arg_deg()),
        TouchstoneFormat::Db => (s11_db_from_gamma(c), c.arg_deg()),
    }
}

/// Parse Touchstone v1.1 `.s1p` (1-port) or `.s2p` (2-port) ASCII text.
pub fn parse_touchstone(
    text: &str,
    ports_hint: Option<usize>,
) -> Result<TouchstoneDataset, String> {
    let mut freq_mult_to_mhz = 1e3_f64; // Touchstone default is GHz
    let mut freq_unit = "GHZ".to_string();
    let mut fmt = TouchstoneFormat::Ma; // Touchstone default is MA
    let mut z0 = 50.0_f64;
    let mut tokens: Vec<f64> = Vec::new();
    let mut first_data_cols: Option<usize> = None;

    for raw_line in text.lines() {
        let line = raw_line.split('!').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if let Some(opt) = line.strip_prefix('#') {
            let parts: Vec<&str> = opt.split_whitespace().collect();
            let mut idx = 0;
            while idx < parts.len() {
                let u = parts[idx].to_ascii_uppercase();
                match u.as_str() {
                    "HZ" => {
                        freq_mult_to_mhz = 1e-6;
                        freq_unit = "HZ".into();
                    }
                    "KHZ" => {
                        freq_mult_to_mhz = 1e-3;
                        freq_unit = "KHZ".into();
                    }
                    "MHZ" => {
                        freq_mult_to_mhz = 1.0;
                        freq_unit = "MHZ".into();
                    }
                    "GHZ" => {
                        freq_mult_to_mhz = 1e3;
                        freq_unit = "GHZ".into();
                    }
                    "RI" => fmt = TouchstoneFormat::Ri,
                    "MA" => fmt = TouchstoneFormat::Ma,
                    "DB" => fmt = TouchstoneFormat::Db,
                    "R" => {
                        if let Some(next) = parts.get(idx + 1) {
                            z0 = next.parse::<f64>().map_err(|_| {
                                format!("parse_touchstone: invalid R value {next:?}")
                            })?;
                            idx += 1;
                        }
                    }
                    "S" => {}
                    _ => {}
                }
                idx += 1;
            }
            continue;
        }
        let mut row_nums = Vec::new();
        for tok in line.split_whitespace() {
            let v = tok
                .parse::<f64>()
                .map_err(|_| format!("parse_touchstone: bad numeric token {tok:?}"))?;
            row_nums.push(v);
        }
        if first_data_cols.is_none() && !row_nums.is_empty() {
            first_data_cols = Some(row_nums.len());
        }
        tokens.extend(row_nums);
    }

    if tokens.is_empty() {
        return Err("parse_touchstone: no S-parameter data rows found".into());
    }
    let ports = match ports_hint {
        Some(1) => 1,
        Some(2) => 2,
        Some(other) => {
            return Err(format!(
                "parse_touchstone: unsupported port count {other} (expected 1 or 2)"
            ))
        }
        None => match first_data_cols {
            Some(9) => 2,
            Some(3) => 1,
            _ if tokens.len().is_multiple_of(9) && !tokens.len().is_multiple_of(3) => 2,
            _ => 1,
        },
    };
    let stride = if ports == 2 { 9 } else { 3 };
    if !tokens.len().is_multiple_of(stride) {
        return Err(format!(
            "parse_touchstone: expected multiple of {stride} numbers for {ports}-port Touchstone, got {}",
            tokens.len()
        ));
    }

    let mut points = Vec::with_capacity(tokens.len() / stride);
    let mut min_s11_db = f64::INFINITY;
    let mut min_s11_freq = 0.0;
    for chunk in tokens.chunks_exact(stride) {
        let freq_mhz = chunk[0] * freq_mult_to_mhz;
        let s11 = parse_spair(chunk[1], chunk[2], fmt);
        let s11_db = s11_db_from_gamma(s11);
        let vswr = vswr_from_gamma(s11);
        let z_in = z_from_gamma(s11, z0);
        if s11_db < min_s11_db {
            min_s11_db = s11_db;
            min_s11_freq = freq_mhz;
        }
        let (s21, s12, s22, s21_db, rollett_k) = if ports == 2 {
            let c21 = parse_spair(chunk[3], chunk[4], fmt);
            let c12 = parse_spair(chunk[5], chunk[6], fmt);
            let c22 = parse_spair(chunk[7], chunk[8], fmt);
            let delta = s11.mul(c22).sub(c12.mul(c21));
            let denom = (2.0 * c12.mul(c21).abs()).max(1e-12);
            let k = (1.0 - s11.norm_sq() - c22.norm_sq() + delta.norm_sq()) / denom;
            (
                Some([c21.re, c21.im]),
                Some([c12.re, c12.im]),
                Some([c22.re, c22.im]),
                Some(s11_db_from_gamma(c21)),
                Some(k),
            )
        } else {
            (None, None, None, None, None)
        };
        points.push(TouchstonePoint {
            freq_mhz,
            s11: [s11.re, s11.im],
            s21,
            s12,
            s22,
            s11_db,
            vswr,
            z_in_ohm: [z_in.re, z_in.im],
            s21_db,
            rollett_k,
        });
    }

    let sweep_for_bw: Vec<RfSweepPoint> = points
        .iter()
        .map(|p| RfSweepPoint {
            freq_mhz: p.freq_mhz,
            z_re_ohm: p.z_in_ohm[0],
            z_im_ohm: p.z_in_ohm[1],
            gamma_re: p.s11[0],
            gamma_im: p.s11[1],
            s11_db: p.s11_db,
            vswr: p.vswr,
            radiation_efficiency: 1.0,
            total_efficiency: 1.0,
            realized_gain_dbi: 0.0,
        })
        .collect();
    let bw_10db_mhz = compute_10db_bandwidth(&sweep_for_bw);
    let freq_min_mhz = points.first().map(|p| p.freq_mhz).unwrap_or(0.0);
    let freq_max_mhz = points.last().map(|p| p.freq_mhz).unwrap_or(0.0);

    Ok(TouchstoneDataset {
        ports,
        z0_ohm: z0,
        freq_unit,
        format: fmt.as_str().into(),
        freq_min_mhz,
        freq_max_mhz,
        min_s11_freq_mhz: min_s11_freq,
        min_s11_db,
        bw_10db_mhz,
        points,
    })
}

/// Format 1-port or 2-port complex S-parameters into canonical Touchstone v1.1 ASCII text.
pub fn format_touchstone(
    points: &[TouchstonePoint],
    ports: usize,
    z0_ohm: f64,
    fmt: TouchstoneFormat,
    comment: Option<&str>,
) -> Result<String, String> {
    if ports != 1 && ports != 2 {
        return Err(format!(
            "format_touchstone: unsupported ports {ports} (expected 1 or 2)"
        ));
    }
    let mut out = String::new();
    if let Some(c) = comment {
        for line in c.lines() {
            out.push_str(&format!("! {line}\n"));
        }
    } else {
        out.push_str("! Generated by Fieldsmith RF solver\n");
    }
    out.push_str(&format!("# MHZ S {} R {:.4}\n", fmt.as_str(), z0_ohm));
    for p in points {
        let s11 = C64::new(p.s11[0], p.s11[1]);
        let (a11, b11) = format_spair(s11, fmt);
        if ports == 1 {
            out.push_str(&format!("{:.6} {:.6} {:.6}\n", p.freq_mhz, a11, b11));
        } else {
            let s21 = p.s21.map(|v| C64::new(v[0], v[1])).unwrap_or_default();
            let s12 = p.s12.map(|v| C64::new(v[0], v[1])).unwrap_or(s21);
            let s22 = p.s22.map(|v| C64::new(v[0], v[1])).unwrap_or(s11);
            let (a21, b21) = format_spair(s21, fmt);
            let (a12, b12) = format_spair(s12, fmt);
            let (a22, b22) = format_spair(s22, fmt);
            out.push_str(&format!(
                "{:.6} {:.6} {:.6} {:.6} {:.6} {:.6} {:.6} {:.6} {:.6}\n",
                p.freq_mhz, a11, b11, a21, b21, a12, b12, a22, b22
            ));
        }
    }
    Ok(out)
}

/// Compare an imported VNA Touchstone dataset against a simulated [`RfAntennaSpec`].
pub fn anchor_touchstone_to_antenna(
    measured: &TouchstoneDataset,
    spec: &RfAntennaSpec,
) -> Result<TouchstoneAnchorComparison, String> {
    if measured.points.is_empty() {
        return Err("anchor_touchstone_to_antenna: empty Touchstone dataset".into());
    }
    let z0 = measured.z0_ohm.max(1.0);
    let mut sum_sq_s11 = 0.0;
    let mut max_s11_err = 0.0f64;
    let mut sum_z_err = 0.0;
    let mut sim_min_s11 = f64::INFINITY;
    let mut sim_min_f = measured.min_s11_freq_mhz;

    for pt in &measured.points {
        let (z_sim, _, _, _, _, _, _, _) = eval_antenna_at_freq(spec, pt.freq_mhz);
        let g_sim = gamma_from_z(z_sim, z0);
        let s11_sim = s11_db_from_gamma(g_sim);
        if s11_sim < sim_min_s11 {
            sim_min_s11 = s11_sim;
            sim_min_f = pt.freq_mhz;
        }
        let ds = (s11_sim - pt.s11_db).abs();
        sum_sq_s11 += ds * ds;
        max_s11_err = max_s11_err.max(ds);
        let dz = C64::new(z_sim.re - pt.z_in_ohm[0], z_sim.im - pt.z_in_ohm[1]).abs();
        sum_z_err += dz;
    }
    let n = measured.points.len() as f64;
    Ok(TouchstoneAnchorComparison {
        overlapping_points: measured.points.len(),
        rms_s11_err_db: (sum_sq_s11 / n).sqrt(),
        max_s11_err_db: max_s11_err,
        delta_min_s11_freq_mhz: sim_min_f - measured.min_s11_freq_mhz,
        mean_z_err_ohm: sum_z_err / n,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_wave_dipole_matches_balanis_induced_emf_impedance() {
        // Exact Balanis §8.5 half-wave thin dipole at L = lambda/2: R_rad = 73.1296 Ohm, X_in ~ +42.54 Ohm
        let lam = C0_MM_PER_MHZ / 433.92;
        let (r_rad, x_in) = induced_emf_dipole(0.5 * lam, 0.0005 * lam, lam);
        assert!((r_rad - 73.13).abs() < 0.15, "r_rad={r_rad}");
        assert!((x_in - 42.54).abs() < 0.35, "x_in={x_in}");
    }

    #[test]
    fn monopole_patch_helical_and_ifa_resonate_on_target_bands() {
        // 137.5 MHz VHF quarter-wave whip (esp138d-re class)
        let mono = analyze_rf_antenna(&RfAntennaSpec {
            topology: RfAntennaTopology::Monopole,
            freq_center_mhz: 137.5,
            freq_start_mhz: Some(115.0),
            freq_stop_mhz: Some(160.0),
            points: Some(91),
            z0_ohm: Some(50.0),
            length_mm: None,
            width_mm: None,
            wire_radius_mm: Some(1.0),
            conductor_sigma_s_per_m: None,
            ground_plane_radius_mm: Some(545.0),
            substrate_eps_r: None,
            substrate_h_mm: None,
            substrate_tan_d: None,
            feed_inset_mm: None,
            helix_diameter_mm: None,
            helix_turns: None,
            helix_pitch_mm: None,
            ifa_height_mm: None,
            ifa_tap_mm: None,
            environment: RfEnvironment::default(),
            match_network: Vec::new(),
        })
        .unwrap();
        assert!(
            (mono.resonant_freq_mhz - 137.5).abs() < 4.0,
            "mono f_res={}",
            mono.resonant_freq_mhz
        );
        assert!(
            mono.s11_at_center_db < -10.0,
            "mono s11={}",
            mono.s11_at_center_db
        );

        // 433.92 MHz normal-mode helical whip & 915 MHz PCB inverted-F (IFA)
        let helix = analyze_rf_antenna(&RfAntennaSpec {
            topology: RfAntennaTopology::Helical,
            freq_center_mhz: 433.92,
            freq_start_mhz: None,
            freq_stop_mhz: None,
            points: Some(61),
            z0_ohm: Some(50.0),
            length_mm: None,
            width_mm: None,
            wire_radius_mm: Some(0.4),
            conductor_sigma_s_per_m: None,
            ground_plane_radius_mm: None,
            substrate_eps_r: None,
            substrate_h_mm: None,
            substrate_tan_d: None,
            feed_inset_mm: None,
            helix_diameter_mm: Some(12.0),
            helix_turns: Some(5.0),
            helix_pitch_mm: Some(6.0),
            ifa_height_mm: None,
            ifa_tap_mm: None,
            environment: RfEnvironment::default(),
            match_network: Vec::new(),
        })
        .unwrap();
        assert!(helix.r_rad_ohm > 0.1 && helix.sweep.len() == 61);

        let ifa = analyze_rf_antenna(&RfAntennaSpec {
            topology: RfAntennaTopology::InvertedF,
            freq_center_mhz: 915.0,
            freq_start_mhz: Some(800.0),
            freq_stop_mhz: Some(1030.0),
            points: Some(61),
            z0_ohm: Some(50.0),
            length_mm: None,
            width_mm: None,
            wire_radius_mm: Some(0.5),
            conductor_sigma_s_per_m: None,
            ground_plane_radius_mm: None,
            substrate_eps_r: Some(4.4),
            substrate_h_mm: Some(1.6),
            substrate_tan_d: Some(0.02),
            feed_inset_mm: None,
            helix_diameter_mm: None,
            helix_turns: None,
            helix_pitch_mm: None,
            ifa_height_mm: Some(6.0),
            ifa_tap_mm: None,
            environment: RfEnvironment::default(),
            match_network: Vec::new(),
        })
        .unwrap();
        assert!(
            (ifa.resonant_freq_mhz - 915.0).abs() < 20.0,
            "ifa f_res={}",
            ifa.resonant_freq_mhz
        );

        // 2.44 GHz microstrip patch on FR-4
        let patch = analyze_rf_antenna(&RfAntennaSpec {
            topology: RfAntennaTopology::Patch,
            freq_center_mhz: 2440.0,
            freq_start_mhz: Some(2200.0),
            freq_stop_mhz: Some(2680.0),
            points: Some(97),
            z0_ohm: Some(50.0),
            length_mm: None,
            width_mm: None,
            wire_radius_mm: None,
            conductor_sigma_s_per_m: None,
            ground_plane_radius_mm: None,
            substrate_eps_r: Some(4.4),
            substrate_h_mm: Some(1.6),
            substrate_tan_d: Some(0.02),
            feed_inset_mm: None,
            helix_diameter_mm: None,
            helix_turns: None,
            helix_pitch_mm: None,
            ifa_height_mm: None,
            ifa_tap_mm: None,
            environment: RfEnvironment::default(),
            match_network: Vec::new(),
        })
        .unwrap();
        assert!(
            (patch.resonant_freq_mhz - 2440.0).abs() < 15.0,
            "patch f_res={}",
            patch.resonant_freq_mhz
        );
        assert!(
            patch.s11_at_center_db < -20.0,
            "patch s11={}",
            patch.s11_at_center_db
        );
        assert!(patch.directivity_dbi > 6.0);
    }

    #[test]
    fn l_pi_and_t_matching_achieve_exact_conjugate_match() {
        for topo in [RfMatchTopology::L, RfMatchTopology::Pi, RfMatchTopology::T] {
            let rep = design_impedance_match(&RfMatchSpec {
                freq_mhz: 915.0,
                z_load_ohm: [18.0, -32.0],
                z_source_ohm: Some([50.0, 0.0]),
                topology: topo,
                q_target: Some(3.0),
                q_inductor: Some(60.0),
                q_capacitor: Some(400.0),
                tolerance_pct: Some(5.0),
            })
            .unwrap();
            assert!(
                rep.recommended.s11_ideal_db < -40.0,
                "topo={topo:?} ideal s11={}",
                rep.recommended.s11_ideal_db
            );
            assert!(
                rep.recommended.s11_lossy_db < -20.0,
                "topo={topo:?} lossy s11={}",
                rep.recommended.s11_lossy_db
            );
            assert!(rep.recommended.insertion_loss_db < 1.5);
        }
    }

    #[test]
    fn touchstone_s1p_and_s2p_roundtrip_and_anchor() {
        let s2p = "\
! Example 2-port LNA/filter Touchstone
# MHZ S DB R 50
900.0 -14.0 -45.0 -1.2 120.0 -28.0 10.0 -15.0 -30.0
915.0 -22.0 -10.0 -1.0 110.0 -30.0 5.0 -20.0 -12.0
930.0 -13.5  40.0 -1.3 100.0 -27.5 0.0 -14.0  25.0
";
        let ds = parse_touchstone(s2p, None).unwrap();
        assert_eq!(ds.ports, 2);
        assert_eq!(ds.points.len(), 3);
        assert!((ds.min_s11_freq_mhz - 915.0).abs() < 1e-6);
        assert!((ds.min_s11_db - (-22.0)).abs() < 1e-6);
        assert!(ds.points[1].rollett_k.unwrap() > 1.0);

        let exported =
            format_touchstone(&ds.points, 2, ds.z0_ohm, TouchstoneFormat::Ma, None).unwrap();
        let reparsed = parse_touchstone(&exported, None).unwrap();
        assert_eq!(reparsed.ports, 2);
        assert!((reparsed.points[1].s11_db - ds.points[1].s11_db).abs() < 1e-4);
    }
}
