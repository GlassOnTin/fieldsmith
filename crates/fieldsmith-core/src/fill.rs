//! Graded lattice fill (GOAL D): a TPMS lattice inside the part's body, its density driven by
//! the solved stress of a load case (or of all cases), the lattice stiffened by coupon-measured
//! homogenisation laws, every case re-solved on the same mesh, and the final mass in grams.
//!
//! The scheme is single-pass: a solid uniform-modulus solve provides the driving stress, the
//! graded parameter field is built from it, and every case re-solves with the graded per-element
//! moduli. Densities are not re-iterated from the graded stress; V7 measures what one pass
//! achieves against the resolved lattice model.
//!
//! # Homogenised stiffness laws
//!
//! Each family/mode pair gets a law `E* = c·ρ^n`, least-squares fitted to resolved
//! finite-element compression coupons produced by `fieldsmith-verify/examples/tpms-coupon.rs`
//! (the RESULT lines of the sweep logs). The fits are in MPa for the coupon's material, whose
//! solid modulus is 1000 MPa; `Law::at` returns the same law relative to the solid modulus.
//! Conventions:
//!
//! * Sheet laws: coupons of 3 cells with a 1-cell interior strain band and mesh-to-wall factor
//!   1; the fits sit within 0.9–8.4 % of their three coupon points (worst: diamond's ρ = 0.3
//!   point, which was measured on a different tie realisation).
//! * Network laws: coupons of 4 cells, band 1, mesh-to-wall factor 0.5; the fits sit within 1 %.
//!
//! Running the other convention moves measured E* by: gyroid/network −7…−14.5 %,
//! diamond/network −4.7…−9.5 %, primitive/network +34…+51 % (primitive's interior strain is not
//! affine over a one-cell band, so its network law carries the wider uncertainty). Sheet
//! cross-checks at a finer mesh (factor 0.5) drift ≤ 6.9 %.
//!
//! All laws were measured on coupon densities in `[RHO_LO, RHO_HI]`; `Law::at` (and
//! `law_stiffness`) evaluates at the nearest bound outside the band. The engine does not use
//! that clamp directly: each element's modulus comes from its sampled material fraction
//! through `element_stiffness`, which blends between Voigt mixing (element ≲ cell, the mesh
//! resolves real wall/skin geometry) and the coupon law on a continuously extended range
//! (`law_extended`: linear to the band's lower bound, measured law on the band, linear blend
//! to the solid modulus at φ = 1). V7 measured the mapping's sub-cell end at −2.1 % and the
//! defect it replaces (per-centroid law, capped at the 0.40 stiffness for all wall elements)
//! at +21…+38 % on the same beam; between h/cell = 1 and 1.5 the blend is an interpolation,
//! not a measurement. `rho_elem` carries each element's material fraction.

use fieldsmith_doc::{Family, Fill, FillMode, Op};
use fieldsmith_field::expr::{self, Expr};
use fieldsmith_field::lattice::{calibration, FillExpr, Grid3};
use fieldsmith_field::volume;
use fieldsmith_field::{Aabb, V3};
use fieldsmith_solve::P2Mesh;

use crate::Facet;
use crate::{
    case_force_report, case_names, fixed_mask, material_of, run_thermal_case, Analysis, CaseResult,
    Clock, Resolution, SetupError,
};

/// Fit band of the stiffness laws, densities in `[RHO_LO, RHO_HI]`.
pub const RHO_LO: f64 = 0.18;
pub const RHO_HI: f64 = 0.40;

/// Stiffness floor for fully void elements, relative to the solid modulus. Enclosed void stays
/// solvable; the envelope still reads its stress, but the void's strain energy is noise.
const VOID_SCALE: f64 = 1e-6;

/// Conduction floor for void elements, relative to the pinned solid conductivity: analog of
/// [`VOID_SCALE`], keeping an enclosed void's Laplace rows solvable. Still-air conduction
/// (~2.6e-8 W/(mm·K)) is not modelled — a void reads as effectively insulated.
const K_VOID_SCALE: f64 = 1e-6;

/// Relative conductivity of one graded element ([`fieldsmith_solve::solve_conduction`]'s `k`): solid
/// elements conduct at the pinned unit, everything else at its material fraction φ floored
/// at [`K_VOID_SCALE`]. Linear-in-φ is the Voigt-style map — near-exact where the mesh
/// resolves the walls (sub-cell), over-reading k where a coarse mesh homogenises tortuous
/// walls (the same caveat the stiffness law documents for its sub-cell end). No conduction
/// law is measured, so the map pretends no fitted constant.
pub fn conductivity_of(class: u8, phi: f64) -> f64 {
    if class == CLASS_SOLID {
        1.0
    } else {
        phi.max(K_VOID_SCALE)
    }
}

/// Jittered samples per element when measuring its material fraction (φ). 32 bounds the
/// per-element sampling noise to ~±0.09 at φ = 0.3, which averages out over the thousands of
/// elements a pocket spans; each element's sample set is seeded from its own index, so the
/// field is deterministic regardless of iteration order.
const PHI_SAMPLES: u32 = 32;

/// Material-fraction thresholds separating the reported classes: an element sampled fully
/// material is solid, fully void is void, anything between is a lattice mixture.
const PHI_SOLID: f64 = 0.98;
const PHI_VOID: f64 = 0.02;

/// Per-element class of the graded part.
pub const CLASS_SOLID: u8 = 0;
pub const CLASS_LATTICE: u8 = 1;
pub const CLASS_VOID: u8 = 2;

/// Largest node count a grade grid may reach (memory guard; three f32 grids plus two copies
/// during the blur). A hit here means the cell size is a small fraction of the part.
const MAX_GRID_NODES: usize = 16_000_000;

/// Solid modulus of the coupon material the laws were fitted against (MPa:
/// `tpms-coupon.rs`'s `young=1000`). Dividing the fitted `c` by it turns the law into the
/// relative stiffness the engine uses.
const COUPON_E: f64 = 1000.0;

/// One homogenised stiffness law: `E* / E_solid = c·ρ^n` on the measured density band, with
/// `c` as measured in MPa on the 1000 MPa coupon.
#[derive(Clone, Copy, Debug)]
struct Law {
    c: f64,
    n: f64,
}

impl Law {
    /// Relative stiffness at a lattice density (dimensionless, ≤ 1 on the measured band).
    fn at(&self, rho: f64) -> f64 {
        (self.c / COUPON_E) * rho.clamp(RHO_LO, RHO_HI).powf(self.n)
    }
}

/// One measured CUBIC anisotropy law (the V36 coupon fits): the C11 value at the fit
/// density (MPa, E_s = 1000) with the C12 and C44 ratios held there. The density shape
/// follows the isotropic law's own (c, n) via `law_cubic_at` below.
#[derive(Clone, Copy, Debug)]
struct CubicFit {
    c11_ref: f64,
    c12_ratio: f64,
    c44_ratio: f64,
}

/// Coupon-measured cubic fits per family and mode (V36's release-run compliance
/// inversion — S11/S12/S44 measured on the 1000 MPa coupons at ρ = 0.22, then C = S⁻¹
/// in closed form; the values here match that report's cubic section to its quoted
/// digits). The [110] inversion is S44 = 4/E45 − 2(S11 + S12) (the earlier printed
/// recipe S44 = 2(1/E45 − S12) was wrong and understated the direction dependence;
/// V42's fit check holds the corrected constants against V36's measured ratios).
/// The Zener anisotropy these carry is the measured finding: primitive sheet Z ≈ 4.38,
/// diamond sheet Z ≈ 0.73 (SOFTER across the diagonal — the opposite sense).
/// `None` where no coupon fit exists yet: the primitive-network family carries only the
/// isotropic law until its coupon is measured.
fn cubic_fit(family: Family, mode: FillMode) -> Option<CubicFit> {
    Some(match (family, mode) {
        (Family::Gyroid, FillMode::Sheet) => CubicFit {
            c11_ref: 102.044,
            c12_ratio: 0.49095,
            c44_ratio: 0.31037,
        },
        (Family::Primitive, FillMode::Sheet) => CubicFit {
            c11_ref: 64.782,
            c12_ratio: 0.51291,
            c44_ratio: 1.06756,
        },
        (Family::Diamond, FillMode::Sheet) => CubicFit {
            c11_ref: 118.418,
            c12_ratio: 0.36658,
            c44_ratio: 0.23232,
        },
        (Family::Gyroid, FillMode::Network) => CubicFit {
            c11_ref: 34.323,
            c12_ratio: 0.41861,
            c44_ratio: 0.65911,
        },
        (Family::Diamond, FillMode::Network) => CubicFit {
            c11_ref: 32.484,
            c12_ratio: 0.48358,
            c44_ratio: 1.50167,
        },
        _ => return None,
    })
}

/// The fit density of the V36 coupon runs — where the measured C11_ref values live.
const RHO_FIT: f64 = 0.22;

/// The cubic material of a lattice element at density φ, from the family's measured
/// fit and the solid material's (E, ν). C11 follows the family's own isotropic stiffness
/// shape over the band (`law_extended` clamped at the band top: the measured ramp from 0
/// applies below, the measured scaling on the band), scaled by the document material's
/// own modulus and normalized to read exactly the fit value at (RHO_FIT, 1000 MPa).
/// Above the band a linear bridge carries C11 to the SOLID isotropic C11 at φ = 1, and
/// the same linear blend carries the C12/C44 ratios from their measured lattice values
/// to the solid's (C12/C11 = λ/(λ+2μ), C44/C11 = μ/(λ+2μ)) — at φ = 1 the triple IS the
/// solid's stiffness tensor.
///
/// Exponent caveat: the density exponent is the family's measured ISOTROPIC one — the
/// direction exponents' equality at other densities is an assumption, not a measurement
/// (V36 measured one density; a rotated-coupon series would settle it). `None` where no
/// coupon fit exists (the primitive-network family) or the result is not Born-stable.
pub fn law_cubic_at(
    family: Family,
    mode: FillMode,
    young_mpa: f64,
    poisson: f64,
    rho: f64,
) -> Option<fieldsmith_solve::ortho::CubicMaterial> {
    let f = cubic_fit(family, mode)?;
    // The shape law, clamped at the band top — the explicit bridge below owns φ > RHO_HI.
    let shape = law_extended(family, mode, rho.min(RHO_HI)) / law_extended(family, mode, RHO_FIT);
    let c11_band = f.c11_ref * (young_mpa / COUPON_E) * shape;
    // The solid isotropic constants the bridge targets at φ = 1: (λ + 2μ, λ, μ).
    let m = fieldsmith_solve::ElasticMaterial::new(young_mpa, poisson);
    let (lam, mu) = (m.lame_lambda(), m.lame_mu());
    let solid_c11 = lam + 2.0 * mu;
    let t = ((rho - RHO_HI) / (1.0 - RHO_HI)).clamp(0.0, 1.0);
    let blend = |measured: f64, solid: f64| measured + t * (solid - measured);
    let c11 = c11_band + t * (solid_c11 - c11_band);
    let c12_ratio = blend(f.c12_ratio, lam / solid_c11);
    let c44_ratio = blend(f.c44_ratio, mu / solid_c11);
    let out = fieldsmith_solve::ortho::CubicMaterial {
        c11,
        c12: c11 * c12_ratio,
        c44: c11 * c44_ratio,
        rot: None,
    };
    if !out.is_stable() {
        return None;
    }
    Some(out)
}

/// Coupon-measured law for a family/mode pair. Provenance and conventions: module header.
fn law(family: Family, mode: FillMode) -> Law {
    match (family, mode) {
        (Family::Gyroid, FillMode::Sheet) => Law { c: 616.9, n: 1.426 },
        (Family::Primitive, FillMode::Sheet) => Law { c: 874.3, n: 2.028 },
        (Family::Diamond, FillMode::Sheet) => Law { c: 585.8, n: 1.208 },
        (Family::Gyroid, FillMode::Network) => Law { c: 858.6, n: 2.133 },
        (Family::Primitive, FillMode::Network) => Law { c: 849.9, n: 1.406 },
        (Family::Diamond, FillMode::Network) => Law { c: 706.5, n: 2.089 },
    }
}

/// The law's relative stiffness at a lattice density — the reference V6 checks the resolved
/// coupon measurements against (and the value the engine assigns lattice elements, modulo the
/// material's own modulus). Exposed for the verifier; the engine's per-element use is via
/// `graded`.
pub fn law_stiffness(family: Family, mode: FillMode, rho: f64) -> f64 {
    law(family, mode).at(rho)
}

/// The measured law extended continuously over the whole density range: linear from 0 at φ = 0
/// to the law's value at `RHO_LO`, the measured law on the band, then linear from the band-top
/// value up to 1 at φ = 1 — so an element that is (nearly) solid material recovers (nearly)
/// the solid modulus, which the bare band clamp would cap at the 0.40 value.
fn law_extended(family: Family, mode: FillMode, phi: f64) -> f64 {
    if phi <= 0.0 {
        return 0.0;
    }
    let l = law(family, mode);
    if phi < RHO_LO {
        return l.at(RHO_LO) * phi / RHO_LO;
    }
    if phi <= RHO_HI {
        return l.at(phi);
    }
    let s_hi = l.at(RHO_HI);
    s_hi + (phi - RHO_HI) / (1.0 - RHO_HI) * (1.0 - s_hi)
}

/// Differentiate [`law_extended`] with respect to element material fraction `φ`:
/// `∂(E*/E_solid) / ∂φ`.
fn d_law_extended_dphi(family: Family, mode: FillMode, phi: f64) -> f64 {
    if phi <= 0.0 {
        return 0.0;
    }
    let l = law(family, mode);
    if phi < RHO_LO {
        return l.at(RHO_LO) / RHO_LO;
    }
    if phi <= RHO_HI {
        return (l.c / COUPON_E) * l.n * phi.powf(l.n - 1.0);
    }
    let s_hi = l.at(RHO_HI);
    (1.0 - s_hi) / (1.0 - RHO_HI)
}

/// Derivative `∂(E_e / E_solid) / ∂φ_e` of [`element_stiffness`] with respect to element
/// material fraction `φ_e`. Used by the exact 3D P2 self-adjoint compliance sensitivity
/// `∂C / ∂ρ_e = -u_eᵀ (∂K_e / ∂ρ_e) u_e` (`VISION.md §5.2 Pillar III`).
pub fn d_element_stiffness_dphi(family: Family, mode: FillMode, phi: f64, h_over_cell: f64) -> f64 {
    let w = ((h_over_cell - 1.0) / 0.5).clamp(0.0, 1.0);
    (1.0 - w) + w * d_law_extended_dphi(family, mode, phi)
}

/// Coupon-measured initial-yield strength law `σ_y*(ρ) / σ_ys = c_y · ρ^{n_y}` per family and
/// mode (V48), fitted in log-log space to the 18 resolved-FE unit-cell compression coupons in
/// `fieldsmith_verify::coupon` across `ρ ∈ {0.2, 0.3, 0.4}` (`N = 3` cells per side). Each
/// coupon's `yield_ratio` combines the Hill–Mandel interior energy equivalence
/// `Σ / σ_eq,rms = √(ρ_mesh · E*_int / E_s)` on the 1-cell interior strain band with the
/// interior 95th-percentile-to-RMS von Mises concentration factor `vm_int_p95 / vm_int_rms`.
/// Stretching-dominated minimal sheets (`gyroid sheet` `n_y = 1.064`, `diamond sheet`
/// `n_y = 1.155`) scale near-linearly with density, whereas bending-dominated strut networks
/// (`gyroid network` `n_y = 1.376`, `primitive network` `n_y = 1.440`, `diamond network`
/// `n_y = 1.678`) scale more steeply.
pub fn law_strength_params(family: Family, mode: FillMode) -> (f64, f64) {
    match (family, mode) {
        (Family::Gyroid, FillMode::Sheet) => (0.3976, 1.064),
        (Family::Primitive, FillMode::Sheet) => (0.7654, 1.445),
        (Family::Diamond, FillMode::Sheet) => (0.4833, 1.155),
        (Family::Gyroid, FillMode::Network) => (0.4858, 1.376),
        (Family::Primitive, FillMode::Network) => (0.9716, 1.440),
        (Family::Diamond, FillMode::Network) => (0.6348, 1.678),
    }
}

/// Dimensionless initial-yield strength `σ_y*(ρ) / σ_ys` on the measured band `[RHO_LO, RHO_HI]`.
pub fn law_strength(family: Family, mode: FillMode, rho: f64) -> f64 {
    let (c, n) = law_strength_params(family, mode);
    c * rho.clamp(RHO_LO, RHO_HI).powf(n)
}

/// The per-family strength law extended continuously over `φ ∈ [0, 1]`: zero at `φ = 0`,
/// linear ramp to `RHO_LO`, the coupon-fitted power law on `[RHO_LO, RHO_HI]`, and a linear
/// bridge to the full solid yield strength `yield_mpa` at `φ = 1`.
pub fn strength_extended(family: Family, mode: FillMode, yield_mpa: f64, phi: f64) -> f64 {
    if phi <= 0.0 {
        return 0.0;
    }
    let (c, n) = law_strength_params(family, mode);
    if phi < RHO_LO {
        return yield_mpa * c * RHO_LO.powf(n) * phi / RHO_LO;
    }
    if phi <= RHO_HI {
        return yield_mpa * c * phi.powf(n);
    }
    let s_hi = yield_mpa * c * RHO_HI.powf(n);
    s_hi + (phi - RHO_HI) / (1.0 - RHO_HI) * (yield_mpa - s_hi)
}

/// Coupon-measured elastic-buckling law `σ_el*(ρ) / E_s = c_b · ρ^{n_b}` per family and mode
/// (V48), fitted in log-log space to the 18 resolved-FE unit-cell coupons across
/// `ρ ∈ {0.2, 0.3, 0.4}`. Each coupon's `buckling_ratio` combines the resolved thin-feature
/// slenderness `(feature / cell)²` (sheet wall thickness `t` with clamped saddle half-wave
/// `4π² / (3(1 − ν²))`; network chamfer-measured thinnest strut diameter `2R` with fixed-fixed
/// nodal half-cell `π²`) with the Hill–Mandel interior compressive stress concentration
/// `√(ρ_mesh · E*_int / E_s) · (vm_int_rms / comp_int_p95)`.
pub fn law_buckling_params(family: Family, mode: FillMode) -> (f64, f64) {
    match (family, mode) {
        (Family::Gyroid, FillMode::Sheet) => (0.9212, 3.263),
        (Family::Primitive, FillMode::Sheet) => (1.8223, 3.275),
        (Family::Diamond, FillMode::Sheet) => (0.6456, 3.208),
        (Family::Gyroid, FillMode::Network) => (2.5959, 2.811),
        (Family::Primitive, FillMode::Network) => (4.7479, 2.786),
        (Family::Diamond, FillMode::Network) => (2.9288, 3.095),
    }
}

/// Dimensionless elastic-buckling stress `σ_el*(ρ) / E_s` on the measured band `[RHO_LO, RHO_HI]`.
pub fn law_buckling(family: Family, mode: FillMode, rho: f64) -> f64 {
    let (c, n) = law_buckling_params(family, mode);
    c * rho.clamp(RHO_LO, RHO_HI).powf(n)
}

/// The per-family buckling law's critical stress (MPa): zero at `φ = 0`, linear ramp up to
/// `RHO_LO`, the coupon-fitted power law on `[RHO_LO, RHO_HI]`, and clamped to the band-top
/// value above `RHO_HI` (conservative for dense lattice walls; solid skin elements are checked
/// by yield instead).
pub fn buckling_extended(family: Family, mode: FillMode, young_mpa: f64, phi: f64) -> f64 {
    if phi <= 0.0 {
        return 0.0;
    }
    let (c, n) = law_buckling_params(family, mode);
    if phi < RHO_LO {
        return young_mpa * c * RHO_LO.powf(n) * phi / RHO_LO;
    }
    young_mpa * c * phi.min(RHO_HI).powf(n)
}

/// Relative stiffness of a filled element from its material fraction φ and the mesh-to-cell
/// ratio h/cell. Two regimes (both measured on the V7 beam, see the module header): at element
/// sizes below the cell the element resolves actual wall/skin geometry and Voigt mixing (φ) is
/// the bending-consistent answer; at one-and-a-half cells and beyond the element spans whole
/// cells and the coupon-measured law applies. Between h/cell = 1 and 1.5 the two are blended
/// linearly in w — an interpolation, not a measurement.
fn element_stiffness(family: Family, mode: FillMode, phi: f64, h_over_cell: f64) -> f64 {
    let w = ((h_over_cell - 1.0) / 0.5).clamp(0.0, 1.0);
    (1.0 - w) * phi + w * law_extended(family, mode, phi)
}

/// Material fraction of a P2 tetrahedron, by jittered uniform sampling of the fill field.
fn phi_of(mesh: &P2Mesh, e: usize, filled: &Expr, samples: u32, rng: &mut Lcg) -> f64 {
    let tet = mesh.tets[e];
    let v = [tet[0], tet[1], tet[2], tet[3]].map(|n| mesh.nodes[n as usize]);
    let mut inside = 0u32;
    let mut lam = [0.0f64; 4];
    for _ in 0..samples {
        // Dirichlet(1,1,1,1): exponentials of uniforms, normalised.
        let mut s = 0.0;
        for l in &mut lam {
            *l = -(rng.next_f64() + 1e-12).ln();
            s += *l;
        }
        let mut pt = [0.0f64; 3];
        for c in 0..3 {
            pt[c] = (lam[0] * v[0][c] + lam[1] * v[1][c] + lam[2] * v[2][c] + lam[3] * v[3][c]) / s;
        }
        if expr::eval(filled, pt).v < 0.0 {
            inside += 1;
        }
    }
    inside as f64 / samples as f64
}

/// Deterministic LCG (the same constants as the verifier's probes) for jittered φ sampling.
struct Lcg(u64);
impl Lcg {
    fn next_f64(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.0 >> 11) as f64) / (1u64 << 53) as f64
    }
}

/// The graded-fill result: everything the solid analysis shares (mesh, case order, loads) plus
/// the graded re-solve and the fill itself.
#[derive(Clone, Debug)]
pub struct Graded {
    /// The fill spec as authored in the document.
    pub spec: Fill,
    /// The filled part's field, `param` carrying the graded parameter grid (mm).
    pub fill: FillExpr,
    /// Per-element modulus, same element order as the analysis mesh.
    pub young: Vec<f64>,
    /// Per-element class from the sampled material fraction φ (see `rho_elem`): `CLASS_SOLID`
    /// (φ ≥ 0.98, e.g. skin and protected zones), `CLASS_VOID` (φ ≤ 0.02, pockets),
    /// `CLASS_LATTICE` (partially filled).
    pub class: Vec<u8>,
    /// Per-element material fraction of the fill (φ), the sampled quantity the modulus is
    /// built from: 1.0 fully solid, 0.0 fully void.
    pub rho_elem: Vec<f64>,
    /// (min, max) of the grading design density over the lattice core — the achieved range
    /// after wall-thickening clamps, i.e. the range the law would be evaluated over at
    /// homogenised mesh sizes. Kept so callers can show whether the design sits inside the
    /// laws' measured band.
    pub rho_design: [f64; 2],
    /// Graded re-solve, one per solid case, same order.
    pub cases: Vec<CaseResult>,
    /// Per-solid-case strength utilization: the max over NON-VOID elements of the
    /// element-centroid von Mises divided by the material fraction's yield strength
    /// (the strength law above; the solid skin's φ = 1 gives the material's full yield).
    /// Values above 1.0 = the local plastic regime at the current load. The document
    /// must carry a yield-stating material or this is absent.
    pub yield_utilization: Vec<Option<f64>>,
    /// Per-solid-case buckling utilization: the max over LATTICE elements of the
    /// compressive magnitude of the most compressive principal stress over the
    /// buckling law's stress (see the `BUCKLING` law above; the solid skin's
    /// yield check covers it instead — a solid region does not strut-buckle).
    /// Values above 1.0 = the local elastic-collapse regime at the current load; the
    /// law's band-top clamp makes the above-band lattice elements err high.
    pub buckling_utilization: Vec<f64>,
    /// Thermal cases re-solved through the graded core, in `doc.thermal_cases()` order: the
    /// conduction solve carries the fill's per-element conductivity map, the expansion solve
    /// the graded moduli. Same case type as the solid path's thermal results.
    pub thermal_cases: Vec<CaseResult>,
    /// Envelope over the graded cases: nodal and per-element von Mises.
    pub envelope: Vec<f64>,
    pub envelope_elem: Vec<f64>,
    /// Envelope over the graded cases: per-element inter-layer peel utilization.
    pub peel_envelope_elem: Vec<f64>,
    pub best_build_angles: [f64; 2],
    pub min_peak_peel: f64,
    pub worst_build_angles: [f64; 2],
    pub max_peak_peel: f64,
    /// Driving stress at which the grade reaches ρmax (90th percentile over lattice-region
    /// elements; above it the density clamps at ρmax).
    pub sigma_ref: f64,
    /// Final mass (g), integrated from the field with the material's density.
    pub mass_g: f64,
    /// Mass of the same part without the fill (g), integrated the same way.
    pub solid_mass_g: f64,
    /// Exact 3D P2 self-adjoint compliance sensitivity `∂C / ∂ρ_e = -u_eᵀ (∂K_e / ∂ρ_e) u_e` (N·mm)
    /// per element (envelope most negative over mechanical cases; `VISION.md §5.2 Pillar III`).
    pub dc_drho_elem: Vec<f64>,
    /// Per-mechanical-case sum `Σ_e (-∂C_c / ∂ρ_e)` over `CLASS_LATTICE` elements (N·mm).
    pub lattice_adjoint_sensitivity_sum: Vec<f64>,
    /// Optional 3D P2 Darcy–Forchheimer hydraulic and two-stream conjugate `ε–NTU` performance
    /// when `doc.hx` is declared (`VISION.md §5.2 Pillar IV.3`).
    pub hx: Option<crate::porous_hx::TpmsHxReport>,
    /// Nodal static pressure field `p(x)` (`kPa`, `mesh.nodes.len()` floats) from the 3D P2
    /// Darcy–Forchheimer porous solve when `doc.hx` is declared.
    pub porous_pressure_kpa: Option<Vec<f64>>,
    pub fill_ms: f64,
    pub solve_ms: f64,
}

/// Cheap numeric spec checks shared by [`graded_of`] and [`preview_fill`]; the case
/// resolution and the stress machinery stay graded-only.
fn check_spec(spec: &Fill) -> Result<(), SetupError> {
    if spec.cell <= 0.0 {
        return Err(SetupError("fill cell size must be positive".into()));
    }
    if let Some(cm) = spec.cell_min {
        if !cm.is_finite() || cm <= 0.0 || cm > spec.cell {
            return Err(SetupError(
                "fill cell_min must satisfy 0 < cell_min <= cell".into(),
            ));
        }
    }
    if spec.skin < 0.0 || spec.margin < 0.0 || spec.min_wall < 0.0 {
        return Err(SetupError(
            "fill skin, margin and min wall must be non-negative".into(),
        ));
    }
    if let Some(sm) = spec.skin_max {
        if !sm.is_finite() || sm < spec.skin {
            return Err(SetupError("fill skin_max must be at least skin".into()));
        }
    }
    if let Some(er) = spec.erode {
        if !er.is_finite() || er < 0.0 {
            return Err(SetupError("fill erode must be non-negative".into()));
        }
    }
    if spec.curve <= 0.0 {
        return Err(SetupError("fill curve must be positive".into()));
    }
    if spec.rho_min <= 0.0 || spec.rho_min > spec.rho_max || spec.rho_max > 1.0 {
        return Err(SetupError(
            "fill densities must satisfy 0 < ρmin ≤ ρmax ≤ 1".into(),
        ));
    }
    Ok(())
}

/// Union of the fill's protected zones: each protected shape as placed (patterns
/// included), offset outward by the margin. `Empty` when the fill protects nothing.
pub(crate) fn keep_zones(doc: &fieldsmith_doc::Document, spec: &Fill) -> Result<Expr, SetupError> {
    let mut keep = Expr::Empty;
    for name in &spec.protect {
        let shape = expr::placed_shape(doc, name)
            .ok_or_else(|| SetupError(format!("fill protects missing shape '{name}'")))?;
        let zone = Expr::Offset {
            d: spec.margin,
            e: Box::new(shape),
        };
        keep = match keep {
            Expr::Empty => zone,
            k => Expr::Combine {
                op: Op::Add,
                blend: 0.0,
                a: Box::new(k),
                b: Box::new(zone),
            },
        };
    }
    Ok(keep)
}

/// Pre-analysis fill look for the viewport: the fill the document authors, on the grade grid
/// the analysed build would use (same bounds, spacing and padding as [`graded_of`]) but with
/// the density uniformly at the spec's ρmax — a clearly visible lattice, the deliberate
/// stand-in before the graded parameter field arrives. A uniform grid keeps the viewport's
/// preview→graded swap a texture upload instead of a recompile when the dimensions match.
/// Runs only the cheap spec checks; no load case, no stress probe, no re-solve.
pub fn preview_fill(doc: &fieldsmith_doc::Document) -> Result<FillExpr, SetupError> {
    let spec = doc
        .fill
        .clone()
        .ok_or_else(|| SetupError("this document has no fill".into()))?;
    check_spec(&spec)?;
    let body = expr::compile_body(doc);
    let b = expr::bounds(&body);
    if b.is_empty() {
        return Err(SetupError("the model is empty".into()));
    }
    let keep = keep_zones(doc, &spec)?;
    let cal = calibration(spec.family, spec.mode);
    let mut p_lo = cal.param_for(spec.rho_min, spec.cell);
    let mut p0 = cal.param_for(spec.rho_max, spec.cell);
    if spec.mode == FillMode::Sheet {
        p_lo = p_lo.max(spec.min_wall);
        p0 = p0.max(spec.min_wall);
    }
    let param_range = if (p0 - p_lo).abs() <= 1e-9 {
        [p0 - 1.0, p0]
    } else {
        [p_lo, p0]
    };
    let cell_min = spec.cell_min.unwrap_or(spec.cell);
    let min_cell = cell_min.min(spec.cell);
    let erode = spec.erode.unwrap_or(0.0).max(0.0);
    let spacing = (min_cell / 2.0).max(1e-3);
    let mut param = grid_over(&b, spacing, spec.cell)?;
    let vary_preview = (cell_min - spec.cell).abs() > 1e-9
        || spec.morph.is_some_and(|m| m != spec.family)
        || erode > 1e-9;
    if param.dims.iter().any(|&d| d < 2) {
        param = Grid3::constant(p0 as f32);
    } else if vary_preview {
        // Ramp smoothly from p_lo to p0 along the dominant bounding-box axis so spatially
        // varying cell size and multi-zone family morphing are immediately visible in the
        // pre-solve Fill (4) viewport.
        let spans = [b.hi[0] - b.lo[0], b.hi[1] - b.lo[1], b.hi[2] - b.lo[2]];
        let ax = if spans[0] >= spans[1] && spans[0] >= spans[2] {
            0
        } else if spans[1] >= spans[2] {
            1
        } else {
            2
        };
        let [nx, ny, nz] = param.dims;
        let denom = spans[ax].max(1e-6);
        for k in 0..nz {
            for j in 0..ny {
                for i in 0..nx {
                    let coord = param.origin[ax]
                        + (match ax {
                            0 => i,
                            1 => j,
                            _ => k,
                        } as f64)
                            * param.spacing;
                    let t = ((coord - b.lo[ax]) / denom).clamp(0.0, 1.0);
                    param.data[(k * ny + j) * nx + i] = (p_lo + (p0 - p_lo) * t) as f32;
                }
            }
        }
    } else {
        param.data.iter_mut().for_each(|v| *v = p0 as f32);
    }
    Ok(FillExpr {
        body,
        skin: spec.skin,
        skin_max: spec.skin_max.unwrap_or(spec.skin),
        erode,
        param_range,
        family: spec.family,
        morph: spec.morph,
        mode: spec.mode,
        cell: spec.cell,
        cell_min,
        min_wall: spec.min_wall,
        rotate: spec.rotate,
        param,
        keep,
    })
}

/// Solid analysis, then grading and a graded re-solve of every case. One call, both solves.
pub fn graded(
    doc: &fieldsmith_doc::Document,
    res: Resolution,
    clock: Clock,
) -> Result<(Analysis, Graded), SetupError> {
    let sys_resolved = crate::declarative_system::resolve_system_doc(doc)?;
    let doc = sys_resolved.as_ref();
    let base = crate::analyse(doc, res, clock)?;
    let g = graded_of(doc, &base, clock, false)?;
    Ok((base, g))
}

/// Grade the fill from an existing solid analysis and re-solve. Mesh, supports and loads are the
/// analysis's; only the per-element moduli change.
pub fn graded_of(
    doc: &fieldsmith_doc::Document,
    base: &Analysis,
    clock: Clock,
    equilibrate: bool,
) -> Result<Graded, SetupError> {
    let sys_resolved = crate::declarative_system::resolve_system_doc(doc)?;
    let mut chan_doc_owned: Option<fieldsmith_doc::Document> = None;
    if let Some(ref ch_res) = base.channel {
        let mut cloned = sys_resolved.as_ref().clone();
        ch_res.apply_bound_bcs(&mut cloned);
        chan_doc_owned = Some(cloned);
    }
    let doc = chan_doc_owned.as_ref().unwrap_or(sys_resolved.as_ref());
    let t0 = clock();
    let spec = doc
        .fill
        .clone()
        .ok_or_else(|| SetupError("this document has no fill".into()))?;
    check_spec(&spec)?;
    let drive: &Vec<f64> = match &spec.case {
        Some(name) => {
            let c = base.cases.iter().find(|c| c.name == *name).ok_or_else(|| {
                SetupError(format!("fill case '{name}': no load case with that name"))
            })?;
            &c.vm_elem
        }
        None => &base.envelope_elem,
    };
    let cal = calibration(spec.family, spec.mode);
    let mat = material_of(doc)?;
    let body = expr::compile_body(doc);
    let b = expr::bounds(&body);
    if b.is_empty() {
        return Err(SetupError("the model is empty".into()));
    }

    // Protected zones: each protected shape as placed (patterns included), offset outward by
    // the margin, unioned with a plain min so the material around it is kept.
    let keep = keep_zones(doc, &spec)?;

    // A parameter-free probe, purely to read the solid/lattice split (`in_core` never looks at
    // `param`); the real fill expression is built once the grades exist.
    let cell_min = spec.cell_min.unwrap_or(spec.cell);
    let min_cell = cell_min.min(spec.cell);
    let probe = FillExpr {
        body: body.clone(),
        skin: spec.skin,
        skin_max: spec.skin,
        erode: 0.0,
        param_range: [0.0, 0.0],
        family: spec.family,
        morph: spec.morph,
        mode: spec.mode,
        cell: spec.cell,
        cell_min,
        min_wall: spec.min_wall,
        rotate: spec.rotate,
        param: Grid3::constant(0.0),
        keep: keep.clone(),
    };

    // The grade grid: half a cell per node, padded a cell beyond the part so surface-adjacent
    // cells interpolate instead of clamping.
    let spacing = (min_cell / 2.0).max(1e-3);
    let pad = spec.cell;
    let mut core = grid_over(&b, spacing, pad)?;
    let [nx, ny, nz] = core.dims;
    let (ox, oy, oz) = (core.origin[0], core.origin[1], core.origin[2]);
    for k in 0..nz {
        for j in 0..ny {
            for i in 0..nx {
                let p = [
                    ox + i as f64 * spacing,
                    oy + j as f64 * spacing,
                    oz + k as f64 * spacing,
                ];
                core.data[(k * ny + j) * nx + i] = if probe.in_core(p) { 1.0 } else { 0.0 };
            }
        }
    }
    let n_nodes = core.data.len();

    // Node density: fallback ρmin, filled from the volume-weighted scatter of the driving
    // stress, normalised at the 90th percentile over lattice-region elements (so the
    // normalisation does not depend on how fine the skin band meshed).
    let mut core_elems: Vec<f64> = Vec::new();
    let mut wsum = vec![0.0f32; n_nodes]; // Σ vol·σ per node
    let mut vsum = vec![0.0f32; n_nodes]; // Σ vol per node
    for (e, sigma_e) in drive.iter().enumerate() {
        let c = centroid(&base.mesh, e);
        if probe.in_core(c) {
            core_elems.push(*sigma_e);
        }
        if let Some(idx) = node_near(&core, c) {
            let v = base.mesh.tet_volume(e) as f32;
            wsum[idx] += v * *sigma_e as f32;
            vsum[idx] += v;
        }
    }
    if core_elems.is_empty() {
        return Err(SetupError(
            "the lattice region is empty: the part is thinner than 2·skin, or every cell is protected"
                .into(),
        ));
    }
    let sigma_ref = quantile(&mut core_elems, 0.9);

    let mut rho = Grid3 {
        origin: core.origin,
        spacing: core.spacing,
        dims: core.dims,
        data: vec![spec.rho_min as f32; n_nodes],
    };
    for i in 0..n_nodes {
        if vsum[i] > 1e-9 {
            let sigma = (wsum[i] / vsum[i]) as f64;
            let t = if sigma_ref > 0.0 {
                (sigma / sigma_ref).clamp(0.0, 1.0)
            } else {
                0.0
            };
            rho.data[i] =
                (spec.rho_min + (spec.rho_max - spec.rho_min) * t.powf(spec.curve)) as f32;
        }
    }
    // Smooth the grades over about a cell (one masked box blur, in-core samples weighted only)
    // so the parameter field varies smoothly rather than per mesh element. When `skin_max > skin`,
    // boundary nodes (`vsum > 0`) also join the blur and halo out by `r` so trilinear samples in
    // the outer skin band interpolate local boundary stress smoothly without clamping to ρmin.
    let r = ((spec.cell / spacing) / 2.0).round().max(1.0) as usize;
    let skin_max = spec.skin_max.unwrap_or(spec.skin);
    let erode = spec.erode.unwrap_or(0.0).max(0.0);
    let rho = if skin_max > spec.skin || erode > 0.0 {
        blur_populated(&rho, &vsum, &core, r)
    } else {
        masked_blur(&rho, &core, r)
    };

    // Parameter grid (mm). Sheet walls are raised to the min printable wall; network struts are
    // not — the ρ↔param relation is family-dependent and the strut thinnest at ρmin is already
    // printable-ish, so network min-wall is disclosed rather than enforced.
    let mut p_lo = cal.param_for(spec.rho_min, spec.cell);
    let mut p_hi = cal.param_for(spec.rho_max, spec.cell);
    if spec.mode == FillMode::Sheet {
        p_lo = p_lo.max(spec.min_wall);
        p_hi = p_hi.max(spec.min_wall);
    }
    let mut param = grid_over(&b, spacing, pad)?;
    let mut rho_design = [f64::MAX, 0.0f64];
    for (i, &vs) in vsum.iter().enumerate() {
        let mut p = cal.param_for(rho.data[i] as f64, spec.cell);
        if spec.mode == FillMode::Sheet {
            p = p.max(spec.min_wall);
        }
        param.data[i] = p as f32;
        if vs > 1e-9 {
            let achieved = cal.rho_for(p, spec.cell);
            rho_design[0] = rho_design[0].min(achieved);
            rho_design[1] = rho_design[1].max(achieved);
        }
    }

    // Element moduli from each element's sampled material fraction of the actual fill (see
    // `element_stiffness` for the mapping); classes follow from the same φ. The fill expression
    // is the classification's ground truth, so a mesh finer than the walls picks the walls up
    // at full modulus and a mesh coarser than the cells homogenises them through the law.
    let fill = FillExpr {
        body: body.clone(),
        skin: spec.skin,
        skin_max,
        erode,
        param_range: [p_lo, p_hi],
        family: spec.family,
        morph: spec.morph,
        mode: spec.mode,
        cell: spec.cell,
        cell_min,
        min_wall: spec.min_wall,
        rotate: spec.rotate,
        param,
        keep: keep.clone(),
    };
    let filled = Expr::Filled(Box::new(fill.clone()));
    let morph_fam = spec.morph.filter(|&m| m != spec.family);
    let mut young = vec![0.0f64; base.mesh.tets.len()];
    let mut class = vec![0u8; base.mesh.tets.len()];
    let mut rho_elem = vec![0.0f64; base.mesh.tets.len()];
    for (e, y) in young.iter_mut().enumerate() {
        let mut rng = Lcg(0x9E37_79B9_7F4A_7C15 ^ (e as u64).wrapping_mul(0xA076_1D64_78BD_542F));
        let phi = phi_of(&base.mesh, e, &filled, PHI_SAMPLES, &mut rng);
        rho_elem[e] = phi;
        class[e] = if phi >= PHI_SOLID {
            CLASS_SOLID
        } else if phi <= PHI_VOID {
            CLASS_VOID
        } else {
            CLASS_LATTICE
        };
        let c = centroid(&base.mesh, e);
        let pv = fill.param.sample(c);
        let a_loc = fill.cell_at_param(pv).max(1e-6);
        let h_over_cell = base.provenance.element_size / a_loc;
        let rel_e = if let Some(fam_hi) = morph_fam {
            let t = fill.grade_at_param(pv);
            let e0 = element_stiffness(spec.family, spec.mode, phi, h_over_cell);
            let e1 = element_stiffness(fam_hi, spec.mode, phi, h_over_cell);
            (1.0 - t) * e0 + t * e1
        } else {
            element_stiffness(spec.family, spec.mode, phi, h_over_cell)
        };
        *y = mat.e * VOID_SCALE.max(rel_e);
    }

    // Mass from the field with the material's density (g/cm³ → g/mm³: ÷1000). The fill never
    // exceeds the body, so both integrals cover the same volume; the difference is the lattice.
    let t_fill = clock();
    let mass_h = (min_cell / 4.0).min(volume::default_spacing(&b));
    let mass_g = volume::integrate(&Expr::Filled(Box::new(fill.clone())), mass_h, None)
        * mat.density
        / 1000.0;
    let solid_mass_g = volume::integrate(&body, mass_h, None) * mat.density / 1000.0;
    let t_solved = clock();

    // Re-solve every case with the graded moduli, on the same mesh and the same loads. The mesh
    // is never trimmed: voids are carried by their stiffness floor.
    let facets: Vec<Facet> = base.surface.iter().map(|&nodes| Facet { nodes }).collect();
    let h = base.provenance.element_size;
    let fixed = fixed_mask(doc, &base.mesh, &facets, h)?;
    let mut node_key: std::collections::HashMap<[u64; 3], u8> = std::collections::HashMap::new();
    for (i, p) in base.mesh.nodes.iter().enumerate() {
        node_key.insert([p[0].to_bits(), p[1].to_bits(), p[2].to_bits()], fixed[i]);
    }
    let graded_material = build_graded_material(&spec, &mat, &class, &rho_elem, &young);
    let mut cases = Vec::new();
    for name in case_names(doc) {
        let (force, reports, prescribed_map) =
            case_force_report(doc, &base.mesh, &facets, &name, h)?;
        let contacts = crate::case_contact_patches(doc, &base.mesh, &facets, &name, h)?;
        let prescribed = crate::prescribed_fn(&node_key, &prescribed_map);
        let mut case = crate::run_case_with_contacts(
            &base.mesh,
            &graded_material,
            &fixed,
            force,
            &contacts,
            name,
            equilibrate,
            &prescribed,
        )?;
        case.load_reports = reports;
        cases.push(case);
    }

    // Thermal cases re-solved through the graded core: conduction runs on the fill's
    // per-element conductivity map (solid pinned at 1, lattice/void scaled by φ — see
    // `conductivity_of`), the expansion solve on the graded moduli. The boundary statements
    // keep their unit-solid reading, same contract as the static path's thermal block.
    let thermal_names = doc.thermal_cases();
    let mut thermal_cases = Vec::new();
    if !thermal_names.is_empty() {
        let alpha = mat.alpha.ok_or_else(|| {
            SetupError(format!(
                "The thermal flow needs a thermal-expansion coefficient and material '{}' \
                 states none — pick a material whose sheet states a CTE, or give a custom \
                 material an a= value",
                doc.material
            ))
        })?;
        // Rebuilt from the stored classes and fractions (same call the wasm test uses), so
        // the map reproduced from the result matches the one this block solved with exactly.
        let k_elem: Vec<f64> = class
            .iter()
            .zip(&rho_elem)
            .map(|(&c, &phi)| conductivity_of(c, phi))
            .collect();
        for name in thermal_names {
            let case = run_thermal_case(
                doc,
                &base.mesh,
                &young,
                mat.nu,
                alpha,
                &fixed,
                &facets,
                name,
                h,
                &k_elem,
                equilibrate,
            )?;
            thermal_cases.push(case);
        }
    }
    // Inter-layer peel utilization across all graded cases for the document's build orientation.
    let (yield_z, shear_z) = mat.effective_layer_strengths();
    let build_angles = doc.solve.build.unwrap_or([0.0, 0.0]);
    let b_hat = crate::overhang::build_axis_from_angles(build_angles[0], build_angles[1]);
    for c in cases.iter_mut().chain(thermal_cases.iter_mut()) {
        crate::populate_case_peel(c, b_hat, yield_z, shear_z);
        for (e, &cls) in class.iter().enumerate() {
            if cls == CLASS_VOID {
                c.peel_elem[e] = 0.0;
            }
        }
        c.max_layer_peel = c.peel_elem.iter().copied().fold(0.0, f64::max);
    }
    let all_for_sweep: Vec<CaseResult> = cases.iter().chain(&thermal_cases).cloned().collect();
    let (best_build_angles, min_peak_peel, worst_build_angles, max_peak_peel) =
        crate::sweep_build_orientations(&all_for_sweep, yield_z, shear_z, Some(&class));

    // The envelope covers every case — mechanical and thermal — matching the solid
    // path's semantics (analyse folds over `cases` after its thermal block pushed the
    // thermal cases in). Without this a load-free graded document reads a zero envelope.
    let all_cases = cases.iter().chain(&thermal_cases);
    let nn = base.mesh.nodes.len();
    let envelope = (0..nn)
        .map(|i| {
            all_cases
                .clone()
                .map(|c| c.von_mises[i])
                .fold(0.0, f64::max)
        })
        .collect();
    let envelope_elem = (0..base.mesh.tets.len())
        .map(|e| all_cases.clone().map(|c| c.vm_elem[e]).fold(0.0, f64::max))
        .collect();
    let peel_envelope_elem = (0..base.mesh.tets.len())
        .map(|e| {
            all_cases
                .clone()
                .map(|c| c.peel_elem[e])
                .fold(0.0, f64::max)
        })
        .collect();

    // Strength utilization per solid case: the max over NON-VOID elements of the
    // element von Mises over the fraction-scaled yield (the strength law above; the solid
    // skin's φ = 1 recovers the material's full yield, and every φ ≤ 1 gives sy ≤ that,
    // so the factor dominates the peak-vm-over-solid-yield floor). Absent without a
    // yield-stating document material.
    let yield_utilization = if mat.yield_strength > 0.0 {
        cases
            .iter()
            .map(|c| {
                let mut worst = 0.0f64;
                for e in 0..base.mesh.tets.len() {
                    if class[e] == CLASS_VOID {
                        continue;
                    }
                    let sy =
                        strength_extended(spec.family, spec.mode, mat.yield_strength, rho_elem[e]);
                    let r = c.vm_elem[e] / sy;
                    if r > worst {
                        worst = r;
                    }
                }
                Some(worst)
            })
            .collect()
    } else {
        cases.iter().map(|_| None).collect()
    };

    // Buckling utilization per solid case (mechanical only, like the yield factor): the
    // max over LATTICE elements of the compressive magnitude — the most-compressive
    // principal's magnitude from the case's centroid stress — over the buckling law's
    // stress. Elements in tension contribute nothing (no compressive load, no wall
    // instability); the skin's φ ≥ the solid floor is the yield factor's business.
    let buckling_utilization = cases
        .iter()
        .map(|c| {
            let mut worst = 0.0f64;
            for e in 0..base.mesh.tets.len() {
                if class[e] != CLASS_LATTICE {
                    continue;
                }
                let sc = -c.sigma_min_elem[e];
                if sc <= 0.0 {
                    continue;
                }
                let r = sc / buckling_extended(spec.family, spec.mode, mat.e, rho_elem[e]);
                if r > worst {
                    worst = r;
                }
            }
            worst
        })
        .collect();

    // Exact 3D P2 self-adjoint compliance sensitivity `∂C / ∂ρ_e = -u_eᵀ (∂K_e / ∂ρ_e) u_e`
    // (`VISION.md §5.2 Pillar III`):
    let mut dc_drho_elem = vec![0.0f64; base.mesh.tets.len()];
    let mut lattice_adjoint_sensitivity_sum = Vec::with_capacity(cases.len());
    for c in &cases {
        let mut case_sum = 0.0f64;
        for e in 0..base.mesh.tets.len() {
            let phi = rho_elem[e];
            let c_pt = centroid(&base.mesh, e);
            let pv = fill.param.sample(c_pt);
            let a_loc = fill.cell_at_param(pv).max(1e-6);
            let h_over_cell = base.provenance.element_size / a_loc;
            let rel_e = element_stiffness(spec.family, spec.mode, phi, h_over_cell).max(VOID_SCALE);
            let d_rel_dphi = d_element_stiffness_dphi(spec.family, spec.mode, phi, h_over_cell);
            let energy_2u =
                fieldsmith_solve::element_strain_energy_2u(&base.mesh, &c.u, e, &graded_material);
            let dc_drho = -energy_2u * (d_rel_dphi / rel_e);
            if dc_drho < dc_drho_elem[e] {
                dc_drho_elem[e] = dc_drho;
            }
            if class[e] == CLASS_LATTICE {
                case_sum += -dc_drho;
            }
        }
        lattice_adjoint_sensitivity_sum.push(case_sum);
    }

    let (hx, porous_pressure_kpa) = if let Some(ref hx_spec) = doc.hx {
        let (rep, p_kpa) =
            crate::porous_hx::solve_tpms_porous_hx(doc, base, &spec, &fill, &mat, hx_spec)?;
        (Some(rep), Some(p_kpa))
    } else {
        (None, None)
    };

    Ok(Graded {
        spec,
        fill,
        young,
        class,
        rho_elem,
        rho_design,
        cases,
        yield_utilization,
        buckling_utilization,
        thermal_cases,
        envelope,
        envelope_elem,
        peel_envelope_elem,
        best_build_angles,
        min_peak_peel,
        worst_build_angles,
        max_peak_peel,
        sigma_ref,
        mass_g,
        solid_mass_g,
        dc_drho_elem,
        lattice_adjoint_sensitivity_sum,
        hx,
        porous_pressure_kpa,
        fill_ms: t_fill - t0,
        solve_ms: clock() - t_solved,
    })
}

/// A grid over the part's bounding box, padded by `cell` on every axis, filled with zeros.
fn grid_over(b: &Aabb, spacing: f64, pad: f64) -> Result<Grid3, SetupError> {
    let mut origin = [0.0f64; 3];
    let mut dims = [1usize; 3];
    for a in 0..3 {
        origin[a] = b.lo[a] - pad;
        dims[a] = (((b.hi[a] + pad) - (b.lo[a] - pad)) / spacing).ceil() as usize + 1;
    }
    let n = dims
        .iter()
        .try_fold(1usize, |acc: usize, &d| acc.checked_mul(d))
        .filter(|&n| n <= MAX_GRID_NODES)
        .ok_or_else(|| {
            SetupError(format!(
                "the grade grid would be too large ({}×{}×{} nodes); increase the fill cell size",
                dims[0], dims[1], dims[2]
            ))
        })?;
    Ok(Grid3 {
        origin,
        spacing,
        dims,
        data: vec![0.0f32; n],
    })
}

/// Centroid of a tet's four CORNER nodes — tets carry 10 P2 nodes and iterating the array
/// would pull the average towards the midside nodes.
fn centroid(mesh: &fieldsmith_solve::P2Mesh, e: usize) -> V3 {
    let corners = [
        mesh.tets[e][0],
        mesh.tets[e][1],
        mesh.tets[e][2],
        mesh.tets[e][3],
    ];
    let mut c = [0.0f64; 3];
    for n in corners.iter() {
        let p = mesh.nodes[*n as usize];
        for a in 0..3 {
            c[a] += p[a];
        }
    }
    c.map(|x| x / 4.0)
}

/// Index of the grid node nearest a point, or None past the grid's edge (the padding zones
/// should not receive scattered stress).
fn node_near(g: &Grid3, p: V3) -> Option<usize> {
    let [nx, ny, nz] = g.dims;
    let mut idx = [0usize; 3];
    for a in 0..3 {
        let n = [nx, ny, nz][a];
        let u = (p[a] - g.origin[a]) / g.spacing;
        if u < -0.5 || u > n as f64 - 0.5 {
            return None;
        }
        idx[a] = u.round().clamp(0.0, (n - 1) as f64) as usize;
    }
    Some((idx[2] * ny + idx[1]) * nx + idx[0])
}

/// One box-blur pass over the grid, weighted by an in/out mask. Masked-out nodes keep their
/// value (the fallback ρmin), so the blur never bleeds into void zones.
fn masked_blur(a: &Grid3, mask: &Grid3, r: usize) -> Grid3 {
    let [nx, ny, nz] = a.dims;
    let mut out = a.clone();
    for k in 0..nz {
        for j in 0..ny {
            for i in 0..nx {
                let base = (k * ny + j) * nx + i;
                if mask.data[base] <= 0.0 {
                    continue;
                }
                let mut sum = 0.0f32;
                let mut wsum = 0.0f32;
                for dk in 0..(2 * r + 1) {
                    let kk = (k + dk) as isize - r as isize;
                    let kk = kk.clamp(0, nz as isize - 1) as usize;
                    for dj in 0..(2 * r + 1) {
                        let jj = (j + dj) as isize - r as isize;
                        let jj = jj.clamp(0, ny as isize - 1) as usize;
                        for di in 0..(2 * r + 1) {
                            let ii = (i + di) as isize - r as isize;
                            let ii = ii.clamp(0, nx as isize - 1) as usize;
                            let idx = (kk * ny + jj) * nx + ii;
                            let w = mask.data[idx];
                            sum += a.data[idx] * w;
                            wsum += w;
                        }
                    }
                }
                if wsum > 0.0 {
                    out.data[base] = sum / wsum;
                }
            }
        }
    }
    out
}

/// Box-blur pass for variable-skin fills (`skin_max > skin`), averaging over populated nodes
/// (`vsum > 0` or `core > 0`) and extending the boundary average one radius `r` into the
/// outer padding so trilinear samples in the skin band do not drop toward `rho_min`.
fn blur_populated(a: &Grid3, vsum: &[f32], core: &Grid3, r: usize) -> Grid3 {
    let [nx, ny, nz] = a.dims;
    let mut out = a.clone();
    for k in 0..nz {
        for j in 0..ny {
            for i in 0..nx {
                let base = (k * ny + j) * nx + i;
                let mut sum = 0.0f32;
                let mut wsum = 0.0f32;
                for dk in 0..(2 * r + 1) {
                    let kk = (k + dk) as isize - r as isize;
                    let kk = kk.clamp(0, nz as isize - 1) as usize;
                    for dj in 0..(2 * r + 1) {
                        let jj = (j + dj) as isize - r as isize;
                        let jj = jj.clamp(0, ny as isize - 1) as usize;
                        for di in 0..(2 * r + 1) {
                            let ii = (i + di) as isize - r as isize;
                            let ii = ii.clamp(0, nx as isize - 1) as usize;
                            let idx = (kk * ny + jj) * nx + ii;
                            if vsum[idx] > 1e-9 || core.data[idx] > 0.0 {
                                sum += a.data[idx];
                                wsum += 1.0;
                            }
                        }
                    }
                }
                if wsum > 0.0 {
                    out.data[base] = sum / wsum;
                }
            }
        }
    }
    out
}

/// q-quantile by sort (the caller guarantees a non-empty slice).
fn quantile(v: &mut [f64], q: f64) -> f64 {
    v.sort_by(f64::total_cmp);
    let i = (((v.len() - 1) as f64) * q).round() as usize;
    v[i]
}

/// Build the graded [`crate::Material`] (isotropic `young` plus optional per-element cubic
/// stiffness triples on `CLASS_LATTICE` elements) from element classes and material fractions.
pub(crate) fn build_graded_material(
    spec: &Fill,
    mat: &crate::materials::Material,
    class: &[u8],
    rho_elem: &[f64],
    young: &[f64],
) -> crate::Material {
    let cubic = cubic_fit(spec.family, spec.mode).map(|_| {
        let m_solid = fieldsmith_solve::ElasticMaterial::new(mat.e, mat.nu);
        let solid_c11 = m_solid.lame_lambda() + 2.0 * m_solid.lame_mu();
        let rot = (spec.rotate != [0.0; 3])
            .then(|| fieldsmith_field::dual::rotation_xyz_deg(spec.rotate));
        (0..young.len())
            .map(|e| {
                if class[e] != CLASS_LATTICE {
                    return None;
                }
                let phi = rho_elem[e];
                let law = law_cubic_at(spec.family, spec.mode, mat.e, mat.nu, phi)?;
                let rel = VOID_SCALE.max(law.c11 / solid_c11);
                let s = rel / (law.c11 / solid_c11);
                Some(fieldsmith_solve::ortho::CubicMaterial {
                    c11: law.c11 * s,
                    c12: law.c12 * s,
                    c44: law.c44 * s,
                    rot,
                })
            })
            .collect::<Vec<_>>()
    });
    crate::Material {
        young: young.to_vec(),
        poisson: mat.nu,
        cubic,
    }
}

pub(crate) struct GradedSmoothBaseline {
    pub drive_0: Vec<f64>,
    pub grid_origin: V3,
    pub grid_spacing: f64,
    pub grid_dims: [usize; 3],
    pub blur_r: usize,
    pub phi_homog_0: Vec<f64>,
    pub mesh_mass_scale: f64,
    pub solid_mass_scale: f64,
    pub material_0: crate::Material,
    pub k_elem_0: Vec<f64>,
}

pub(crate) struct GradedPerturbedProps {
    pub spec: Fill,
    pub base_mat: crate::materials::Material,
    pub phi_elem: Vec<f64>,
    pub material: crate::Material,
    pub k_elem: Vec<f64>,
    pub mass_g: f64,
    pub solid_mass_g: f64,
}

fn smooth_masked_blur(a: &Grid3, mask: &Grid3, r: usize) -> Grid3 {
    let [nx, ny, nz] = a.dims;
    let mut out = a.clone();
    for k in 0..nz {
        for j in 0..ny {
            for i in 0..nx {
                let base = (k * ny + j) * nx + i;
                let m_b = mask.data[base].clamp(0.0, 1.0);
                if m_b <= 0.0 {
                    continue;
                }
                let mut sum = 0.0f32;
                let mut wsum = 0.0f32;
                for dk in 0..(2 * r + 1) {
                    let kk = (k + dk) as isize - r as isize;
                    let kk = kk.clamp(0, nz as isize - 1) as usize;
                    for dj in 0..(2 * r + 1) {
                        let jj = (j + dj) as isize - r as isize;
                        let jj = jj.clamp(0, ny as isize - 1) as usize;
                        for di in 0..(2 * r + 1) {
                            let ii = (i + di) as isize - r as isize;
                            let ii = ii.clamp(0, nx as isize - 1) as usize;
                            let idx = (kk * ny + jj) * nx + ii;
                            let w = mask.data[idx];
                            sum += a.data[idx] * w;
                            wsum += w;
                        }
                    }
                }
                if wsum > 0.0 {
                    out.data[base] = (1.0 - m_b) * a.data[base] + m_b * (sum / wsum);
                }
            }
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn build_smooth_fill_expr_and_fractions(
    sdoc: &fieldsmith_doc::Document,
    mesh: &P2Mesh,
    base_h: f64,
    drive_0: &[f64],
    sigma_ref_0: f64,
    grid_origin: V3,
    grid_spacing: f64,
    grid_dims: [usize; 3],
    blur_r: usize,
) -> Result<(Fill, FillExpr, Vec<f64>), SetupError> {
    let spec = sdoc
        .fill
        .clone()
        .ok_or_else(|| SetupError("this document has no fill".into()))?;
    check_spec(&spec)?;
    let cal0 = calibration(spec.family, spec.mode);
    let morph_fam = spec.morph.filter(|&m| m != spec.family);
    let cal1 = morph_fam.map(|m| calibration(m, spec.mode));
    let body = expr::compile_body(sdoc);
    let keep = keep_zones(sdoc, &spec)?;
    let cell_min = spec.cell_min.unwrap_or(spec.cell);
    let skin_max = spec.skin_max.unwrap_or(spec.skin);
    let erode = spec.erode.unwrap_or(0.0).max(0.0);
    let has_keep = !matches!(keep, Expr::Empty);

    let [nx, ny, nz] = grid_dims;
    let n_nodes = nx * ny * nz;
    let h_core_occ = (0.5 * grid_spacing).max(0.15);
    let mut core = Grid3 {
        origin: grid_origin,
        spacing: grid_spacing,
        dims: grid_dims,
        data: vec![0.0f32; n_nodes],
    };
    for k in 0..nz {
        for j in 0..ny {
            for i in 0..nx {
                let p = [
                    grid_origin[0] + i as f64 * grid_spacing,
                    grid_origin[1] + j as f64 * grid_spacing,
                    grid_origin[2] + k as f64 * grid_spacing,
                ];
                let d0 = expr::eval(&body, p);
                let d_in = fieldsmith_field::dual::D::new(d0.v + spec.skin, d0.g);
                let d_core = if has_keep {
                    let kv = expr::eval(&keep, p);
                    let neg_k =
                        fieldsmith_field::dual::D::new(-kv.v, [-kv.g[0], -kv.g[1], -kv.g[2]]);
                    fieldsmith_field::dual::dmax(d_in, neg_k)
                } else {
                    d_in
                };
                core.data[(k * ny + j) * nx + i] = volume::occupancy(d_core, h_core_occ) as f32;
            }
        }
    }

    let mut wsum = vec![0.0f32; n_nodes];
    let mut vsum = vec![0.0f32; n_nodes];
    for (e, &sigma_e) in drive_0.iter().enumerate() {
        let c = centroid(mesh, e);
        let ux = (c[0] - grid_origin[0]) / grid_spacing;
        let uy = (c[1] - grid_origin[1]) / grid_spacing;
        let uz = (c[2] - grid_origin[2]) / grid_spacing;
        if ux < -0.5
            || ux > nx as f64 - 0.5
            || uy < -0.5
            || uy > ny as f64 - 0.5
            || uz < -0.5
            || uz > nz as f64 - 0.5
        {
            continue;
        }
        let v = mesh.tet_volume(e).abs() as f32;
        let step_a = |n: usize, u: f64| -> (usize, usize, f32) {
            if n <= 1 {
                (0, 0, 0.0)
            } else {
                let uc = u.clamp(0.0, (n - 1) as f64);
                let i0 = (uc.floor() as usize).min(n - 2);
                (i0, i0 + 1, (uc - i0 as f64) as f32)
            }
        };
        let (ix0, ix1, fx) = step_a(nx, ux);
        let (iy0, iy1, fy) = step_a(ny, uy);
        let (iz0, iz1, fz) = step_a(nz, uz);
        let wx = [1.0 - fx, fx];
        let wy = [1.0 - fy, fy];
        let wz = [1.0 - fz, fz];
        let ix = [ix0, ix1];
        let iy = [iy0, iy1];
        let iz = [iz0, iz1];
        for (kz, &wz_v) in wz.iter().enumerate() {
            for (jy, &wy_v) in wy.iter().enumerate() {
                for (ix_i, &wx_v) in wx.iter().enumerate() {
                    let wt = wx_v * wy_v * wz_v;
                    if wt > 0.0 {
                        let idx = (iz[kz] * ny + iy[jy]) * nx + ix[ix_i];
                        vsum[idx] += wt * v;
                        wsum[idx] += wt * v * sigma_e as f32;
                    }
                }
            }
        }
    }

    let mut rho = Grid3 {
        origin: grid_origin,
        spacing: grid_spacing,
        dims: grid_dims,
        data: vec![spec.rho_min as f32; n_nodes],
    };
    for i in 0..n_nodes {
        if vsum[i] > 1e-9 {
            let sigma = (wsum[i] / vsum[i]) as f64;
            let t = if sigma_ref_0 > 0.0 {
                (sigma / sigma_ref_0).clamp(0.0, 1.0)
            } else {
                0.0
            };
            rho.data[i] =
                (spec.rho_min + (spec.rho_max - spec.rho_min) * t.powf(spec.curve)) as f32;
        }
    }
    let rho = if skin_max > spec.skin || erode > 0.0 {
        blur_populated(&rho, &vsum, &core, blur_r)
    } else {
        smooth_masked_blur(&rho, &core, blur_r)
    };

    let mut p_lo = cal0.param_for(spec.rho_min, spec.cell);
    let mut p_hi = cal0.param_for(spec.rho_max, spec.cell);
    if spec.mode == FillMode::Sheet {
        p_lo = p_lo.max(spec.min_wall);
        p_hi = p_hi.max(spec.min_wall);
    }
    let mut param = Grid3 {
        origin: grid_origin,
        spacing: grid_spacing,
        dims: grid_dims,
        data: vec![0.0f32; n_nodes],
    };
    for i in 0..n_nodes {
        let mut p = cal0.param_for(rho.data[i] as f64, spec.cell);
        if spec.mode == FillMode::Sheet {
            p = p.max(spec.min_wall);
        }
        param.data[i] = p as f32;
    }

    let fill = FillExpr {
        body,
        skin: spec.skin,
        skin_max,
        erode,
        param_range: [p_lo, p_hi],
        family: spec.family,
        morph: spec.morph,
        mode: spec.mode,
        cell: spec.cell,
        cell_min,
        min_wall: spec.min_wall,
        rotate: spec.rotate,
        param,
        keep,
    };

    let has_keep = !matches!(fill.keep, Expr::Empty);
    let h_occ_body = (0.5 * base_h).max(0.15);
    let mut phi_homog = vec![0.0f64; mesh.tets.len()];
    for (e, slot) in phi_homog.iter_mut().enumerate() {
        let tet = mesh.tets[e];
        let v = [tet[0], tet[1], tet[2], tet[3]].map(|n| mesh.nodes[n as usize]);
        let mut rng = Lcg(0x9E37_79B9_7F4A_7C15 ^ (e as u64).wrapping_mul(0xA076_1D64_78BD_542F));
        let mut acc = 0.0f64;
        let mut lam = [0.0f64; 4];
        for _ in 0..PHI_SAMPLES {
            let mut s = 0.0;
            for l in &mut lam {
                *l = -(rng.next_f64() + 1e-12).ln();
                s += *l;
            }
            let pt = [
                (lam[0] * v[0][0] + lam[1] * v[1][0] + lam[2] * v[2][0] + lam[3] * v[3][0]) / s,
                (lam[0] * v[0][1] + lam[1] * v[1][1] + lam[2] * v[2][1] + lam[3] * v[3][1]) / s,
                (lam[0] * v[0][2] + lam[1] * v[1][2] + lam[2] * v[2][2] + lam[3] * v[3][2]) / s,
            ];
            let pv = fill.param.sample(pt);
            let d_outer = fill.outer_body(pt);
            let occ_body = if erode > 0.0 {
                volume::occupancy(d_outer, h_occ_body)
            } else {
                1.0
            };
            let skin_loc = fill.skin_at_param(pv);
            let occ_shell = if skin_loc <= 1e-9 && !has_keep {
                0.0
            } else {
                let h_occ_skin = (0.6 * base_h).min(1.1 * skin_loc.max(0.2)).max(0.12);
                let d_skin = fieldsmith_field::dual::D::new(
                    -(d_outer.v + skin_loc),
                    [-d_outer.g[0], -d_outer.g[1], -d_outer.g[2]],
                );
                let d_shell = if has_keep {
                    fieldsmith_field::dual::dmin(d_skin, expr::eval(&fill.keep, pt))
                } else {
                    d_skin
                };
                volume::occupancy(d_shell, h_occ_skin)
            };
            let a_loc = fill.cell_at_param(pv).max(1e-6);
            let w_loc = fill.wall_at_param(pv);
            let rho_lat = if let Some(c1) = cal1 {
                let t = fill.grade_at_param(pv);
                (1.0 - t) * cal0.rho_for(w_loc, a_loc) + t * c1.rho_for(w_loc, a_loc)
            } else {
                cal0.rho_for(w_loc, a_loc)
            };
            acc += occ_body * (occ_shell + (1.0 - occ_shell) * rho_lat);
        }
        *slot = (acc / PHI_SAMPLES as f64).clamp(0.0, 1.0);
    }

    Ok((spec, fill, phi_homog))
}

pub(crate) fn prepare_graded_smooth_baseline(
    sdoc_0: &fieldsmith_doc::Document,
    solid_base: &Analysis,
    graded_0: &Graded,
    rho_mat_0: &[f64],
) -> Result<GradedSmoothBaseline, SetupError> {
    let spec = &graded_0.spec;
    let drive_0: Vec<f64> = match &spec.case {
        Some(name) => solid_base
            .cases
            .iter()
            .find(|c| c.name == *name)
            .ok_or_else(|| SetupError(format!("fill case '{name}': no load case with that name")))?
            .vm_elem
            .clone(),
        None => solid_base.envelope_elem.clone(),
    };
    let mat_0 = material_of(sdoc_0)?;
    let body = expr::compile_body(sdoc_0);
    let b = expr::bounds(&body);
    let min_cell = spec.cell_min.unwrap_or(spec.cell).min(spec.cell);
    let spacing = (min_cell / 2.0).max(1e-3);
    let pad = spec.cell;
    let grid_0 = grid_over(&b, spacing, pad)?;
    let base_h = solid_base.provenance.element_size;
    let blur_r = ((spec.cell / grid_0.spacing) / 2.0).round().max(1.0) as usize;

    let (_, _, phi_homog_0) = build_smooth_fill_expr_and_fractions(
        sdoc_0,
        &solid_base.mesh,
        base_h,
        &drive_0,
        graded_0.sigma_ref,
        grid_0.origin,
        grid_0.spacing,
        grid_0.dims,
        blur_r,
    )?;

    let mut raw_graded_m0 = 0.0f64;
    let mut raw_solid_m0 = 0.0f64;
    for (e, &phi) in graded_0.rho_elem.iter().enumerate() {
        let v_rho = solid_base.mesh.tet_volume(e).abs() * rho_mat_0[e] / 1000.0;
        raw_graded_m0 += v_rho * phi;
        raw_solid_m0 += v_rho;
    }
    let mesh_mass_scale = if raw_graded_m0 > 1e-12 {
        graded_0.mass_g / raw_graded_m0
    } else {
        1.0
    };
    let solid_mass_scale = if raw_solid_m0 > 1e-12 {
        graded_0.solid_mass_g / raw_solid_m0
    } else {
        1.0
    };
    let material_0 = build_graded_material(
        spec,
        &mat_0,
        &graded_0.class,
        &graded_0.rho_elem,
        &graded_0.young,
    );
    let k_elem_0: Vec<f64> = graded_0
        .class
        .iter()
        .zip(&graded_0.rho_elem)
        .map(|(&c, &phi)| conductivity_of(c, phi))
        .collect();

    Ok(GradedSmoothBaseline {
        drive_0,
        grid_origin: grid_0.origin,
        grid_spacing: grid_0.spacing,
        grid_dims: grid_0.dims,
        blur_r,
        phi_homog_0,
        mesh_mass_scale,
        solid_mass_scale,
        material_0,
        k_elem_0,
    })
}

pub(crate) fn eval_graded_perturbed_props(
    sdoc_pert: &fieldsmith_doc::Document,
    mesh_pert: &P2Mesh,
    base_h: f64,
    graded_0: &Graded,
    base_smooth: &GradedSmoothBaseline,
    rho_mat_pert: &[f64],
) -> Result<GradedPerturbedProps, SetupError> {
    let base_mat = material_of(sdoc_pert)?;
    let (spec, fill, phi_homog_pert) = build_smooth_fill_expr_and_fractions(
        sdoc_pert,
        mesh_pert,
        base_h,
        &base_smooth.drive_0,
        graded_0.sigma_ref,
        base_smooth.grid_origin,
        base_smooth.grid_spacing,
        base_smooth.grid_dims,
        base_smooth.blur_r,
    )?;

    let morph_fam = spec.morph.filter(|&m| m != spec.family);
    let ne = mesh_pert.tets.len();
    let mut phi_elem = vec![0.0f64; ne];
    let mut young = vec![0.0f64; ne];
    let mut k_elem = vec![0.0f64; ne];
    let mut raw_graded_m = 0.0f64;
    let mut raw_solid_m = 0.0f64;

    for e in 0..ne {
        let d_phi = phi_homog_pert[e] - base_smooth.phi_homog_0[e];
        let phi = (graded_0.rho_elem[e] + d_phi).clamp(0.0, 1.0);
        phi_elem[e] = phi;

        let c = centroid(mesh_pert, e);
        let pv = fill.param.sample(c);
        let a_loc = fill.cell_at_param(pv).max(1e-6);
        let h_over_cell = base_h / a_loc;
        let rel_e = if let Some(fam_hi) = morph_fam {
            let t = fill.grade_at_param(pv);
            let e0 = element_stiffness(spec.family, spec.mode, phi, h_over_cell);
            let e1 = element_stiffness(fam_hi, spec.mode, phi, h_over_cell);
            (1.0 - t) * e0 + t * e1
        } else {
            element_stiffness(spec.family, spec.mode, phi, h_over_cell)
        };
        young[e] = base_mat.e * VOID_SCALE.max(rel_e);
        k_elem[e] = conductivity_of(graded_0.class[e], phi);

        let v_rho = mesh_pert.tet_volume(e).abs() * rho_mat_pert[e] / 1000.0;
        raw_graded_m += v_rho * phi;
        raw_solid_m += v_rho;
    }

    let material = build_graded_material(&spec, &base_mat, &graded_0.class, &phi_elem, &young);
    Ok(GradedPerturbedProps {
        spec,
        base_mat,
        phi_elem,
        material,
        k_elem,
        mass_g: base_smooth.mesh_mass_scale * raw_graded_m,
        solid_mass_g: base_smooth.solid_mass_scale * raw_solid_m,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use fieldsmith_doc::fsm;

    fn parse(src: &str) -> fieldsmith_doc::Document {
        fsm::parse(&format!("fieldsmith 1\n{src}")).expect("valid test document")
    }

    fn now() -> f64 {
        use std::time::Instant;
        thread_local!(static T0: Instant = Instant::now());
        T0.with(|t| t.elapsed().as_secs_f64() * 1000.0)
    }

    /// Tension bar with a graded gyroid-sheet fill.
    const BAR: &str = "\
name \"Fill test bar\"
custommaterial steel200 e=200000 nu=0.3 yield=250 density=7.85
material steel200
box bar size=(40, 10, 10) at=(20, 5, 5)
region cap = bar.nx
region tip = bar.px
support clamp cap fixed=xyz
load pull tip force=(1200, 0, 0)
fill gyroid sheet cell=4 skin=1 rho=(0.2, 0.6)
";

    #[test]
    fn the_cubic_law_reads_the_fits_and_bridges_to_the_solid() {
        // The fit point: (family, ρ = 0.22, E = 1000, ν = 0.3) must reproduce the V36
        // fit values exactly (C11_ref, the ratios, and the measured Zener).
        let g_sheet = law_cubic_at(Family::Gyroid, FillMode::Sheet, 1000.0, 0.3, 0.22)
            .expect("gyroid sheet has a fit");
        assert!((g_sheet.c11 - 102.044).abs() < 1e-2, "C11 {}", g_sheet.c11);
        assert!((g_sheet.c12 / g_sheet.c11 - 0.49095).abs() < 1e-4);
        assert!((g_sheet.c44 / g_sheet.c11 - 0.31037).abs() < 1e-4);
        let z = 2.0 * g_sheet.c44 / (g_sheet.c11 - g_sheet.c12);
        assert!((z - 1.2194).abs() < 1e-3, "Zener {z}");
        // The whole table: stable, and the Zener matches each family's measured value
        // (the corrected [110] inversion — V42's fit check holds these against V36).
        let want = [
            (Family::Gyroid, FillMode::Sheet, 1.2194),
            (Family::Primitive, FillMode::Sheet, 4.3834),
            (Family::Diamond, FillMode::Sheet, 0.7335),
            (Family::Gyroid, FillMode::Network, 2.2674),
            (Family::Diamond, FillMode::Network, 5.8157),
        ];
        for &(fam, mode, z_want) in &want {
            let c = law_cubic_at(fam, mode, 1000.0, 0.3, 0.22).expect("fit exists");
            assert!(c.is_stable(), "{fam:?}/{mode:?}: {c:?}");
            let z = 2.0 * c.c44 / (c.c11 - c.c12);
            assert!(
                (z - z_want).abs() < 1e-3,
                "{fam:?}/{mode:?}: Z {z} vs {z_want}"
            );
        }
        // No coupon fit for the primitive network: None, not a guess.
        assert!(
            law_cubic_at(Family::Primitive, FillMode::Network, 1000.0, 0.3, 0.22).is_none(),
            "the primitive network has no V36 coupon fit"
        );
        // The solid bridge: at φ = 1 the triple IS the solid's isotropic stiffness.
        let (e, nu) = (1000.0f64, 0.3);
        let m = fieldsmith_solve::ElasticMaterial::new(e, nu);
        let (lam, mu) = (m.lame_lambda(), m.lame_mu());
        let c1 = law_cubic_at(Family::Gyroid, FillMode::Sheet, e, nu, 1.0).expect("solid bridge");
        let eq = |x: f64, y: f64| assert!((x - y).abs() <= 1e-9 * (y.abs() + 1.0));
        eq(c1.c11, lam + 2.0 * mu);
        eq(c1.c12, lam);
        eq(c1.c44, mu);
        // The modulus scaling is linear in the document material's E.
        let c2 =
            law_cubic_at(Family::Gyroid, FillMode::Sheet, 2000.0, 0.3, 0.22).expect("fit exists");
        assert!(
            (c2.c11 - 2.0 * g_sheet.c11).abs() < 1e-9 * g_sheet.c11,
            "E scaling"
        );
    }

    #[test]
    fn the_buckling_law_is_a_subordinate_readout_above_its_crossover() {
        let (e, sy) = (1500.0f64, 47.0f64);
        for fam in [Family::Gyroid, Family::Primitive, Family::Diamond] {
            for mode in [FillMode::Sheet, FillMode::Network] {
                let (cy, ny) = law_strength_params(fam, mode);
                let (cb, nb) = law_buckling_params(fam, mode);
                let phi_star = ((sy * cy) / (e * cb)).powf(1.0 / (nb - ny));
                let raw_b = e * cb * phi_star.powf(nb);
                let raw_s = sy * cy * phi_star.powf(ny);
                assert!(
                    (raw_b - raw_s).abs() <= 1e-12 * raw_s,
                    "{fam:?}/{mode:?}: raw laws cross at φ* = {phi_star}: {raw_b} vs {raw_s}"
                );
                assert!(
                    phi_star < RHO_LO,
                    "{fam:?}/{mode:?}: PETG crossover φ* = {phi_star} must sit below RHO_LO"
                );
                for phi in [RHO_LO, 0.22, 0.3, RHO_HI] {
                    assert!(
                        strength_extended(fam, mode, sy, phi)
                            < buckling_extended(fam, mode, e, phi),
                        "{fam:?}/{mode:?} at φ = {phi}: yield allowable {0} binds below buckling {1}",
                        strength_extended(fam, mode, sy, phi),
                        buckling_extended(fam, mode, e, phi)
                    );
                }
            }
        }
    }

    #[test]
    fn graded_bar_smoke() {
        let d = parse(BAR);
        let (base, g) = graded(&d, Resolution::Size(1.5), now).expect("graded analysis");
        assert_eq!(g.cases.len(), base.cases.len());
        let solid = &base.cases[0];
        let graded_case = &g.cases[0];
        assert!(
            graded_case.solve.converged,
            "re-solve did not converge: {:?}",
            graded_case.solve
        );

        // The lattice is softer than the solid bar, so it deflects more.
        assert!(
            graded_case.max_displacement > solid.max_displacement,
            "graded deflection {:.6} vs solid {:.6}",
            graded_case.max_displacement,
            solid.max_displacement
        );

        // Classes: a real lattice with skin and pockets.
        let (mut n_solid, mut n_lat, mut n_void) = (0usize, 0usize, 0usize);
        for &k in &g.class {
            match k {
                CLASS_SOLID => n_solid += 1,
                CLASS_LATTICE => n_lat += 1,
                _ => n_void += 1,
            }
        }
        assert!(
            n_solid > 0 && n_lat > 0 && n_void > 0,
            "solid={n_solid} lattice={n_lat} void={n_void}"
        );

        // Moduli: every element strictly positive and at most the solid modulus; the modulus is
        // exactly the mapped material fraction (self-consistency of `element_stiffness`);
        // fully solid elements recover the solid modulus exactly and fully void ones sit on
        // the floor.
        let mat = material_of(&d).unwrap();
        let h_over_cell = base.provenance.element_size / g.spec.cell;
        for i in 0..g.young.len() {
            let y = g.young[i];
            let phi = g.rho_elem[i];
            assert!((0.0..=1.0).contains(&phi), "rho_elem[{i}] = {phi}");
            assert!(y > 0.0 && y <= mat.e * (1.0 + 1e-9), "young[{i}] = {y}");
            let mapped = mat.e
                * VOID_SCALE.max(element_stiffness(
                    g.spec.family,
                    g.spec.mode,
                    phi,
                    h_over_cell,
                ));
            assert!(
                (y - mapped).abs() < 1e-6 * mat.e,
                "young[{i}] = {y} does not match the φ mapping ({mapped}) at φ = {phi}"
            );
            if phi >= PHI_SOLID {
                assert!((y - mat.e).abs() < 1e-6 * mat.e, "solid young[{i}] = {y}",);
            } else if phi <= PHI_VOID {
                assert!(y <= mat.e * 1e-4, "void young[{i}] = {y}");
            }
        }

        // Classes follow φ.
        for (i, (&k, &r)) in g.class.iter().zip(&g.rho_elem).enumerate() {
            match k {
                CLASS_SOLID => assert!(r >= PHI_SOLID, "rho_elem[{i}] = {r} on solid"),
                CLASS_LATTICE => assert!(r > PHI_VOID && r < PHI_SOLID, "rho_elem[{i}] = {r}"),
                _ => assert!(r <= PHI_VOID, "rho_elem[{i}] = {r} on void"),
            }
        }

        // The design-density range is surfaced through rho_design: this bar (cell 4, no wall=
        // param) clamps every sheet wall to the 0.8 mm default minimum, so the achieved design
        // density sits at ρ ≈ 0.62 — above the law's measured band, which `rho_design` makes
        // visible (the law itself clamps on the band; the mesh here runs sub-cell so moduli
        // come from φ either way).
        assert!(
            g.rho_design[0] > 0.5 && g.rho_design[1] < 0.75,
            "design density range {:?}",
            g.rho_design
        );

        // Masses in grams, lattice below the solid part, and the field-level volume near the
        // solid one (the fill's skin keeps it above the lattice mass).
        assert!(g.solid_mass_g > 0.0, "solid mass {:.6}", g.solid_mass_g);
        assert!(
            g.mass_g > 0.0 && g.mass_g < g.solid_mass_g,
            "masses {:.6} / {:.6}",
            g.mass_g,
            g.solid_mass_g
        );
        // Bar is 40×10×10 = 4000 mm³ of 7.85 g/cm³ steel ≈ 31.4 g; the solid integral should land
        // with a few percent of that (meshing trims nothing at this h).
        assert!(
            (g.solid_mass_g - 31.4).abs() < 1.0,
            "solid mass {:.3} g",
            g.solid_mass_g
        );

        assert!(g.sigma_ref > 0.0, "sigma_ref = {}", g.sigma_ref);
        assert!(g.fill_ms >= 0.0 && g.solve_ms >= 0.0);

        // Verify 3D P2 self-adjoint lattice compliance sensitivities `∂C / ∂ρ_e <= 0`
        // (`VISION.md §5.2 Pillar III`):
        assert_eq!(g.dc_drho_elem.len(), base.mesh.tets.len());
        assert_eq!(g.lattice_adjoint_sensitivity_sum.len(), g.cases.len());
        assert!(
            g.dc_drho_elem.iter().all(|&dc| dc <= 0.0),
            "self-adjoint compliance sensitivity dC/drho_e must be non-positive everywhere"
        );
        assert!(
            g.lattice_adjoint_sensitivity_sum[0] > 0.0,
            "integrated lattice compliance sensitivity must be strictly positive, got {}",
            g.lattice_adjoint_sensitivity_sum[0]
        );

        // The graded readout must also carry a real stress field: the envelope over the graded
        // cases matches the single case's.
        for (m, c) in g.envelope.iter().zip(&graded_case.von_mises) {
            assert!((m - c).abs() < 1e-9);
        }
        assert!(graded_case.max_von_mises > 0.0);
    }

    #[test]
    fn fill_case_error() {
        // A fill case that no load case defines is a setup error naming it.
        let src = BAR.replace(
            "fill gyroid sheet cell=4 skin=1 rho=(0.2, 0.6)",
            "fill gyroid sheet cell=4 skin=1 rho=(0.2, 0.6) case=\"ghost\"",
        );
        let d = parse(&src);
        let err = graded(&d, Resolution::Size(1.5), now).expect_err("ghost case must be rejected");
        assert!(err.0.contains("ghost"), "error: {}", err.0);
        assert!(err.0.contains("no load case"), "error: {}", err.0);
    }

    #[test]
    fn no_fill_error() {
        let src = BAR
            .split("\n")
            .filter(|l| !l.starts_with("fill"))
            .collect::<Vec<_>>()
            .join("\n");
        let d = parse(&src);
        let err = graded(&d, Resolution::Size(1.5), now).expect_err("no fill must be rejected");
        assert!(err.0.contains("no fill"), "error: {}", err.0);
    }

    /// The preview's parameter grid is exactly the graded build's grid (same geometry — the
    /// invariant the viewport's texture-only preview→graded swap relies on) and is uniform
    /// at the ρmax parameter. The uniform value itself is not pinned here (it clamps to the
    /// app's default minimum sheet wall, owned by the document layer's defaults).
    #[test]
    fn preview_grid_matches_the_graded_grid_geometry() {
        let d = parse(BAR);
        let fx = preview_fill(&d).expect("preview fill");
        let (_, g) = graded(&d, Resolution::Size(1.5), now).expect("graded analysis");
        assert_eq!(fx.param.dims, g.fill.param.dims);
        assert_eq!(fx.param.origin, g.fill.param.origin);
        assert_eq!(fx.param.spacing, g.fill.param.spacing);
        let v0 = fx.param.data[0];
        assert!(fx.param.data.iter().all(|&v| v == v0), "preview is uniform");
        assert_eq!(fx.family, g.spec.family);
        assert_eq!(fx.mode, g.spec.mode);
        assert_eq!(fx.cell, g.spec.cell);
        assert_eq!(fx.skin, g.spec.skin);
    }

    #[test]
    fn preview_fill_rejects_bad_numbers() {
        let d = parse(&BAR.replace("rho=(0.2, 0.6)", "rho=(0.6, 0.2)"));
        let err = preview_fill(&d).expect_err("inverted densities must be rejected");
        assert!(err.0.contains("ρmin"), "error: {}", err.0);
        let d = parse(&BAR.replace("cell=4", "cell=0"));
        let err = preview_fill(&d).expect_err("zero cell must be rejected");
        assert!(err.0.contains("cell size"), "error: {}", err.0);
    }

    #[test]
    fn preview_needs_a_fill() {
        let src = BAR
            .split("\n")
            .filter(|l| !l.starts_with("fill"))
            .collect::<Vec<_>>()
            .join("\n");
        let d = parse(&src);
        let err = preview_fill(&d).expect_err("no fill must be rejected");
        assert!(err.0.contains("no fill"), "error: {}", err.0);
    }

    #[test]
    fn protected_neighbourhood_is_solid() {
        // A protected cylinder near the bar's tip: elements around it stay solid, and the
        // lattice lives on beyond the margin.
        let src = BAR
            .replace(
                "fill gyroid sheet cell=4 skin=1 rho=(0.2, 0.6)",
                "fill gyroid sheet cell=4 skin=1 rho=(0.2, 0.6) protect=stub margin=3",
            )
            .replace(
                "region tip = bar.px",
                "region tip = bar.px\ncylinder stub r=3 h=2 at=(30, 5, 5)",
            );
        let d = parse(&src);
        let (base, g) = graded(&d, Resolution::Size(1.5), now).expect("graded analysis");
        let mat = material_of(&d).unwrap();
        let n_lat = g.class.iter().filter(|&&k| k == CLASS_LATTICE).count();
        assert!(n_lat > 0, "lattice vanished with margin=3");
        // Within 1 mm of the stub surface (the margin is 3) every element samples fully
        // material, so its class must be solid. Out to 2 mm an element's sample points can
        // reach past the margin edge, so the guarantee it tests there is stiffness, not class.
        let mut near_solid = 0;
        for e in 0..base.mesh.tets.len() {
            let c = centroid(&base.mesh, e);
            let xy = ((c[0] - 30.0).powi(2) + (c[1] - 5.0).powi(2)).sqrt() - 3.0;
            let dz = (c[2] - 5.0).abs() - 1.0;
            let dist = (xy.max(0.0).powi(2) + dz.max(0.0).powi(2)).sqrt();
            if dist <= 1.0 {
                assert_eq!(
                    g.class[e], CLASS_SOLID,
                    "non-solid class {dist:.2} mm inside the protected zone"
                );
                near_solid += 1;
            } else if dist <= 2.0 {
                assert!(
                    g.young[e] >= 0.8 * mat.e,
                    "young = {:.3}·E only, {dist:.2} mm inside the margin",
                    g.young[e] / mat.e
                );
                near_solid += 1;
            }
        }
        assert!(near_solid > 0, "no elements near the stub");
    }

    /// Tension bar (the fill fixture) with two Dirichlet temperature faces driving a
    /// steady thermal case: cap at 100 °C, tip at 0 °C. `a=` is required — the graded
    /// thermal block runs the same analyse-time CTE guard the static path does.
    const THERMAL_BAR: &str = "\
name \"Fill thermal bar\"
custommaterial steel200 e=200000 nu=0.3 yield=250 density=7.85 a=1.2e-5
material steel200
box bar size=(40, 10, 10) at=(20, 5, 5)
region cap = bar.nx
region tip = bar.px
support clamp cap fixed=xyz
load pull tip force=(1200, 0, 0)
temperature hot cap temp=100 case=\"Thermal 1\"
temperature cold tip temp=0
fill gyroid sheet cell=4 skin=1 rho=(0.2, 0.6)
";

    /// Corner-affine ∇T recovery on a P2 element — same helper as the solve crate's
    /// thermal tests, where it is exact for the piecewise-affine profiles these cases
    /// carry.
    fn affine_gradient(mesh: &P2Mesh, e: usize, t: &[f64]) -> [f64; 3] {
        let tt = &mesh.tets[e];
        let x = [0usize, 1, 2, 3].map(|i| mesh.nodes[tt[i] as usize]);
        let tv = [
            t[tt[0] as usize],
            t[tt[1] as usize],
            t[tt[2] as usize],
            t[tt[3] as usize],
        ];
        let rhs = [tv[1] - tv[0], tv[2] - tv[0], tv[3] - tv[0]];
        let rows = [0usize, 1, 2].map(|r| {
            [
                x[r + 1][0] - x[0][0],
                x[r + 1][1] - x[0][1],
                x[r + 1][2] - x[0][2],
            ]
        });
        let det = |m: &[[f64; 3]; 3]| {
            m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
                - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
                + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
        };
        let denom = det(&rows);
        let mut g = [0.0f64; 3];
        for (j, gj) in g.iter_mut().enumerate() {
            let mj = [
                [
                    if j == 0 { rhs[0] } else { rows[0][0] },
                    if j == 1 { rhs[0] } else { rows[0][1] },
                    if j == 2 { rhs[0] } else { rows[0][2] },
                ],
                [
                    if j == 0 { rhs[1] } else { rows[1][0] },
                    if j == 1 { rhs[1] } else { rows[1][1] },
                    if j == 2 { rhs[1] } else { rows[1][2] },
                ],
                [
                    if j == 0 { rhs[2] } else { rows[2][0] },
                    if j == 1 { rhs[2] } else { rows[2][1] },
                    if j == 2 { rhs[2] } else { rows[2][2] },
                ],
            ];
            *gj = det(&mj) / denom;
        }
        g
    }

    /// Dissipation ∫ k|∇T|² dV term by term via the corner-affine recovery.
    fn dissipation(mesh: &P2Mesh, t: &[f64], k: &[f64]) -> f64 {
        (0..mesh.tets.len())
            .map(|e| {
                let g = affine_gradient(mesh, e, t);
                k[e] * (g[0] * g[0] + g[1] * g[1] + g[2] * g[2]) * mesh.tet_volume(e).abs()
            })
            .sum()
    }

    #[test]
    fn graded_thermal_flow_goes_through_the_core() {
        let d = parse(THERMAL_BAR);
        let (base, g) = graded(&d, Resolution::Size(1.5), now).expect("graded analysis");

        // Wiring: the graded result carries one result per document thermal case, in
        // document order, each with the mesh's temperature field.
        let names = d.thermal_cases();
        assert_eq!(names, ["Thermal 1"]);
        assert_eq!(g.thermal_cases.len(), names.len());
        let solid_t = base
            .cases
            .iter()
            .find(|c| c.name == "Thermal 1")
            .expect("solid thermal case")
            .temperature
            .as_ref()
            .expect("solid temperature");
        let graded_t = g.thermal_cases[0]
            .temperature
            .as_ref()
            .expect("graded temperature");
        assert!(
            g.thermal_cases[0].solve.converged
                && g.thermal_cases[0].conduction.as_ref().unwrap().converged,
            "graded thermal case did not converge"
        );
        assert_eq!(
            graded_t.len(),
            base.mesh.nodes.len(),
            "temperature node count"
        );

        // The solid case's field is the affine 100 − 2.5·x (face spacing 40), so its
        // dissipation is the analytic ∫k|∇T|²dV = 1·2.5²·4000 = 25000; check the FE field
        // reproduces it before trusting the graded comparison.
        let nn = base.mesh.nodes.len();
        let solid = dissipation(&base.mesh, solid_t, &vec![1.0; nn]);
        let q = 2.5f64;
        let want = q * q * 4000.0;
        assert!(
            (solid - want).abs() < 5e-6 * want,
            "solid dissipation {solid} vs analytic {want}"
        );

        // The graded field's dissipation with the fill's per-element map (rebuilt from the
        // stored classes and fractions, the same source the solve used) is strictly smaller
        // — k_rel = φ ≤ 1 everywhere and the quadratic-form bound says the graded solve's
        // minimiser over the same trial space dissipates no more than the solid field's
        // restriction to it.
        let k_elem: Vec<f64> = g
            .class
            .iter()
            .zip(&g.rho_elem)
            .map(|(&c, &phi)| conductivity_of(c, phi))
            .collect();
        assert!(k_elem.iter().all(|k| *k > 0.0 && *k <= 1.0 + 1e-12));
        let graded = dissipation(&base.mesh, graded_t, &k_elem);
        assert!(
            graded < 0.75 * solid,
            "graded dissipation {graded} not clearly below the solid {solid}"
        );
    }

    /// Envelope semantics: the solid path documents the tracked stress as the envelope
    /// over every case — mechanical and thermal (analyse folds its envelope over `cases`
    /// after pushing thermal cases into it). The graded path must match, or the two
    /// levels of the same document disagree about worst-case stress. Sourced from a
    /// load-free document: the only stress on the part is thermal, so the graded
    /// envelope is exactly the thermal cases' own max.
    const THERMAL_ONLY_BAR: &str = "\
name \"Fill thermal-only bar\"
custommaterial steel200 e=200000 nu=0.3 yield=250 density=7.85 a=1.2e-5
material steel200
box bar size=(40, 10, 10) at=(20, 5, 5)
region cap = bar.nx
region tip = bar.px
support clamp cap fixed=xyz
temperature hot cap temp=100 case=\"Thermal 1\"
temperature cold tip temp=0
fill gyroid sheet cell=4 skin=1 rho=(0.2, 0.6)
";

    #[test]
    fn graded_envelope_covers_the_thermal_case() {
        let d = parse(THERMAL_ONLY_BAR);
        let (base, g) = graded(&d, Resolution::Size(8.0), now).expect("graded analysis");

        // The document has no loads, so the graded path runs no mechanical re-solves and
        // every stress on the part comes from the thermal case.
        assert!(
            g.cases.is_empty(),
            "load-free document graded a mechanical case"
        );
        assert_eq!(g.thermal_cases.len(), 1);
        let thermal = &g.thermal_cases[0];
        assert!(
            thermal.solve.converged && thermal.conduction.as_ref().unwrap().converged,
            "graded thermal case did not converge"
        );

        // Guard degeneracy: the clamped cap blocks the expansion, so the field carries
        // real stress — without this the equality below would pass on an empty solve.
        assert!(
            thermal.max_vm_elem > 1e-6,
            "graded thermal vm degenerate: {:.3e} MPa",
            thermal.max_vm_elem
        );

        // The envelope over {nothing} ∪ {thermal} with non-negative von Mises is the
        // thermal case's own field — bit-exact, the fold is the same f64::max.
        assert_eq!(
            g.envelope_elem.len(),
            thermal.vm_elem.len(),
            "element count"
        );
        assert_eq!(g.envelope.len(), thermal.von_mises.len(), "node count");
        for (e, (env, vm)) in g.envelope_elem.iter().zip(&thermal.vm_elem).enumerate() {
            assert_eq!(env, vm, "envelope_elem[{e}] {env} vs thermal {vm}");
        }
        for (i, (env, vm)) in g.envelope.iter().zip(&thermal.von_mises).enumerate() {
            assert_eq!(env, vm, "envelope[{i}] {env} vs thermal {vm}");
        }
        assert_eq!(
            g.envelope_elem.len(),
            base.mesh.tets.len(),
            "envelope_elem spans the mesh"
        );
    }
}
