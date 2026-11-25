//! The analysis pipeline: document → field → tetrahedral mesh → boundary conditions → P2 solve →
//! nodal results. Runs identically natively (CLI, verification tests) and in a Web Worker.

pub mod calibrate;
pub mod channel;
pub mod contracts;
pub mod declarative_system;
pub mod fill;
pub mod fsmz;
pub mod import;
pub mod machine_bridge;
pub mod optimise;
pub mod overhang;
pub mod porous_hx;
pub mod probe;
pub mod regions;
pub mod rung;
pub mod sensitivity;
pub mod step;
pub mod steptess;
pub mod transient;
pub mod uq;
pub mod voxel;

use fieldsmith_doc::loaddist::LoadFn;
use fieldsmith_doc::spatial::SpatialFn;
use fieldsmith_doc::{materials, Document, LoadDir, LoadKind};
use fieldsmith_field::expr::{self, Expr};
use fieldsmith_mesh::{stuff, Quality};
use fieldsmith_solve::{
    compliance, element_pressure_spatial, element_stress, element_stress_thermal,
    layer_peel_utilization, min_compressive, nodal_stress, nodal_stress_mat, nodal_stress_thermal,
    nodal_stress_thermal_multi, solve, solve_conduction_spatial, solve_unilateral_contact,
    thermal_load, thermal_load_multi, upper_compliance, von_mises, ContactFacet, ContactPatch,
    HeatFluxBc, P2Mesh, Problem, RobinBc, SolveReport, SolverOptions, SpatialHeatFluxBc,
    SpatialRobinBc, Stress, ThermalRefData, V3,
};
use serde::{Deserialize, Serialize};

pub use fieldsmith_solve::{ContactReport, ContactSolveOutput, Material};
pub use regions::{face_frame, region_facets, region_facets_exact, FaceFrame, Facet};

/// Monotonic clock in milliseconds (wall clock natively, `performance.now()` in the browser).
pub type Clock = fn() -> f64;

/// Wall-clock milliseconds, for measuring durations. The `std` clock natively; the JS clock
/// in the browser, because wasm32's std has no clock and panics at `Instant::now`.
pub fn now_ms() -> f64 {
    #[cfg(target_arch = "wasm32")]
    {
        js_sys::Date::now()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        thread_local! {
            static T0: std::time::Instant = std::time::Instant::now();
        }
        T0.with(|t| t.elapsed().as_secs_f64() * 1000.0)
    }
}

/// How fine an analysis to run.
#[derive(Clone, Copy, Debug)]
pub enum Resolution {
    /// Target element size (mm).
    Size(f64),
    /// Aim for about this many degrees of freedom.
    Dofs(usize),
}

#[derive(Clone, Debug, Serialize)]
pub struct CaseResult {
    pub name: String,
    /// Nodal displacement, 3 per node (mm).
    #[serde(skip)]
    pub u: Vec<f64>,
    #[serde(skip)]
    pub stress: Vec<Stress>,
    #[serde(skip)]
    pub von_mises: Vec<f64>,
    /// Von Mises at each element centroid. V3.md: P2 strains extrapolated to element corners
    /// overshoot near curved free edges, so the stress readout is built on the centroid
    /// statistic, not on recovered nodal maxima.
    #[serde(skip)]
    pub vm_elem: Vec<f64>,
    /// Most compressive principal stress at each element centroid (≤ 0; MPa) — the
    /// buckling indicator's load measure, the twin of `vm_elem`. Serde-skipped like the
    /// other per-element fields.
    #[serde(skip)]
    pub sigma_min_elem: Vec<f64>,
    /// Element-centroid stress tensors `σ` (MPa) — kept in memory for layer-peel and
    /// build-orientation evaluation.
    #[serde(skip)]
    pub stress_elem: Vec<Stress>,
    /// Equivalent plastic strain at each element centroid (`%`, `0.0` on elastic/linear cases).
    #[serde(skip)]
    pub plastic_strain_elem: Vec<f64>,
    /// Nodal 3D temperature gradient `[∂T/∂x, ∂T/∂y, ∂T/∂z]` (`°C/mm`, `3 * nn` floats) on thermal cases.
    #[serde(skip)]
    pub grad_t_nodal: Option<Vec<f64>>,
    /// Nodal inter-layer peel utilization `√((max(0, σ_nn)/S_z)² + (τ_nt/S_s)²)` (dimensionless).
    #[serde(skip)]
    pub peel_nodal: Vec<f64>,
    /// Element-centroid inter-layer peel utilization (dimensionless).
    #[serde(skip)]
    pub peel_elem: Vec<f64>,
    /// Peak element-centroid inter-layer peel utilization across this case.
    #[serde(skip)]
    pub max_layer_peel: f64,
    /// Nodal unilateral contact normal pressure (`MPa`, `0.0` outside active compression),
    /// populated when one or more `contact` statements apply to this case.
    #[serde(skip)]
    pub contact_pressure: Vec<f64>,
    pub max_von_mises: f64,
    pub max_vm_elem: f64,
    pub max_displacement: f64,
    /// The raw-force compliance fᵀu of the load vector the solve actually saw:
    /// mechanical loads on a mechanical case, the thermal-expansion pseudo-load on a
    /// thermal case. By Galerkin orthogonality this is a(u_h, u_h) ≥ 0 for a converged
    /// solve, and a certified lower bound C_h ≤ C_true on the exact compliance —
    /// strict when the exact solution leaves the P2 span, exact when the mesh
    /// represents it. Meaningful only with `solve.converged`
    /// (fieldsmith-solve's `bounds` tests pin the theorem).
    pub compliance: f64,
    /// The recovered-stress upper bound C(σ*) (N·mm) when the equilibration ran; absent
    /// from the canon and the wire unless the caller asked for it. Certified up to the
    /// P2 interpolation defect (crates/fieldsmith-solve/src/dual.rs).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compliance_upper: Option<f64>,
    pub solve: SolveReport,
    /// Provenance of each load in this case, in document order: the applied resultant
    /// and moment, and the face-fit numbers of distributed loads. Empty for the
    /// verifier's resolved-model runs (which call `run_case` directly), and for
    /// thermal cases (whose driver is the conduction field, not a load).
    pub load_reports: Vec<LoadReport>,
    /// Certified unilateral Signorini contact summaries (`contact` statements active on this case).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contact_reports: Vec<ContactReport>,
    /// Per-material continuum breakdown on multi-material assemblies (`!labelled.is_empty()`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub material_summaries: Vec<MaterialCaseSummary>,
    /// Analytical Hertzian bearing/socket-rim contact & brinelling checks (`hertz` statements).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hertz_reports: Vec<HertzContactReport>,
    /// Nodal temperature (°C) for a thermal case — the conduction field, rendered with
    /// a legend in the Results lens. `None` on mechanical cases.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<Vec<f64>>,
    /// The conduction solve's report for a thermal case (`solve` is the expansion
    /// solve's own report). `None` on mechanical cases.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conduction: Option<SolveReport>,
}

/// Per-material continuum statistics for a solved case in a multi-material assembly.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MaterialCaseSummary {
    pub material_id: String,
    pub material_name: String,
    pub is_primary: bool,
    pub elements: usize,
    pub volume_mm3: f64,
    pub mass_g: f64,
    pub e_mpa: f64,
    pub nu: f64,
    pub yield_mpa: f64,
    pub max_vm_elem: f64,
    pub safety_factor: f64,
    pub max_displacement: f64,
    pub max_uz: f64,
}

/// Closed-form Hertzian line or spherical-point bearing contact & brinelling summary.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HertzContactReport {
    pub id: String,
    pub mode: String,
    pub target_material_id: String,
    pub target_material_name: String,
    pub indenter_material_id: String,
    pub r_mm: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contact_length_mm: Option<f64>,
    pub force_n: f64,
    pub wedge: f64,
    pub e_star_mpa: f64,
    pub half_width_or_radius_mm: f64,
    pub p0_mpa: f64,
    pub p0_wedge_mpa: f64,
    pub target_yield_mpa: f64,
    pub yield_sf: f64,
    pub brinell_sf: f64,
    pub brinells: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct Provenance {
    pub elements: usize,
    pub order: u8,
    pub nodes: usize,
    pub dofs: usize,
    pub element_size: f64,
    pub mesh_ms: f64,
    pub solve_ms: f64,
    /// Time in the thermal cases' conduction and expansion solves; 0.0 for a document
    /// without temperature statements. `total_ms` includes it.
    pub thermal_ms: f64,
    pub total_ms: f64,
    pub quality: Quality,
    pub iterations: usize,
}

#[derive(Debug)]
pub struct Analysis {
    pub mesh: P2Mesh,
    pub fixed: Vec<u8>,
    pub young: Vec<f64>,
    pub poisson: f64,
    pub mass_g: f64,
    pub yield_strength: f64,
    pub yield_z: f64,
    pub shear_z: f64,
    pub build_angles: [f64; 2],
    pub best_build_angles: [f64; 2],
    pub min_peak_peel: f64,
    pub worst_build_angles: [f64; 2],
    pub max_peak_peel: f64,
    pub overhang: crate::overhang::OverhangReport,
    pub cases: Vec<CaseResult>,
    /// Max over cases of nodal von Mises.
    pub envelope: Vec<f64>,
    /// Max over cases of element-centroid von Mises.
    pub envelope_elem: Vec<f64>,
    /// Max over cases of element-centroid inter-layer peel utilization.
    pub peel_envelope_elem: Vec<f64>,
    /// Boundary triangles of the P2 mesh: 6 node ids each (corners, then midsides 01, 12, 20).
    pub surface: Vec<[u32; 6]>,
    /// Element that owns each surface facet (index into `mesh.tets`), same order as `surface`.
    pub surface_owner: Vec<u32>,
    /// Index into `doc.regions` of the region each surface facet matches, `u32::MAX` for none.
    /// Best effort: a region whose field evaluation fails is left unmatched (`validate()`
    /// reports those); where several regions claim a facet the last one in document order wins.
    pub surface_region: Vec<u32>,
    /// Facet ids matched by each region, blocks in `doc.regions` order. Unlike
    /// `surface_region`, every claimant keeps its set: a facet claimed by several regions
    /// appears in each claiming region's block, so per-region consumers (view glyphs) find
    /// the facets their constraints actually act on.
    pub region_facet_sets: Vec<Vec<u32>>,
    pub provenance: Provenance,
    /// First mode frequencies when a modal run was requested (`analyse_full(…, Some(n))`).
    /// The mesh is shared, so the frequencies come free of extra meshing; the modal
    /// solve's own time is in `ModalResult.solve_ms`, which `provenance` does not include.
    pub modes: Option<fieldsmith_solve::modal::ModalResult>,
    /// Transient thermo-elastic trajectory per thermal case when `doc.solve.t_end` is set.
    /// Empty for steady-state solves.
    pub transient: Vec<transient::TransientCaseReport>,
    /// Solved 0D/1D declarative `system` profiles, 3D `section` extractions, and converged
    /// `objectives` when `doc.system_block` is `Some`.
    pub system: Option<declarative_system::DeclarativeSystemVisual>,
    /// CNC machine digital-twin result (compliance map + modes + deflection field + pre-compensated
    /// G-code + residual) when `doc.machine_block` is `Some`. Analytical, no FEM mesh required.
    pub machine: Option<fieldsmith_solve::machine::CompensationResult>,
    /// Converged 1D SDF / graded-TPMS channel <-> 3D P2 thermo-elastic fixed-point result when
    /// `doc.channel` is `Some`.
    pub channel: Option<channel::CoupledChannelResult>,
}

/// Problems the user can fix, reported in their words.
#[derive(Clone, Debug)]
pub struct SetupError(pub String);

impl std::fmt::Display for SetupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

pub fn material_of(doc: &Document) -> Result<materials::Material, SetupError> {
    materials::find(doc, &doc.material)
        .ok_or_else(|| SetupError(format!("unknown material '{}'", doc.material)))
}

/// Per-material continuum statistics (volume, mass, bowing `|u_z|`, peak `vm_elem`, elastic SF)
/// on a multi-material tetrahedral mesh.
pub fn compute_material_summaries(
    mesh: &P2Mesh,
    mat_table: &[materials::Material],
    mat_elem: &[u16],
    u: &[f64],
    vm_elem: &[f64],
) -> Vec<MaterialCaseSummary> {
    let nm = mat_table.len();
    let nn = mesh.nodes.len();
    let mut counts = vec![0usize; nm];
    let mut vols = vec![0.0f64; nm];
    let mut max_vm = vec![0.0f64; nm];
    let mut node_has_mat = vec![false; nm * nn];
    for (e, tet) in mesh.tets.iter().enumerate() {
        let mi = mat_elem[e] as usize;
        counts[mi] += 1;
        vols[mi] += mesh.tet_volume(e).abs();
        if let Some(&vm) = vm_elem.get(e) {
            if vm > max_vm[mi] {
                max_vm[mi] = vm;
            }
        }
        let base = mi * nn;
        for &v in tet {
            node_has_mat[base + v as usize] = true;
        }
    }
    let mut out = Vec::with_capacity(nm);
    for (mi, m) in mat_table.iter().enumerate() {
        if counts[mi] == 0 && mi > 0 {
            continue;
        }
        let mut max_disp = 0.0f64;
        let mut max_uz = 0.0f64;
        let base = mi * nn;
        for n in 0..nn {
            if !node_has_mat[base + n] {
                continue;
            }
            let ux = u.get(3 * n).copied().unwrap_or(0.0);
            let uy = u.get(3 * n + 1).copied().unwrap_or(0.0);
            let uz = u.get(3 * n + 2).copied().unwrap_or(0.0);
            let d = (ux * ux + uy * uy + uz * uz).sqrt();
            if d > max_disp {
                max_disp = d;
            }
            if uz.abs() > max_uz {
                max_uz = uz.abs();
            }
        }
        let vol = vols[mi];
        let mass_g = vol * m.density / 1000.0;
        let vm = max_vm[mi];
        let sf = if vm > 1e-12 {
            m.yield_strength / vm
        } else {
            0.0
        };
        out.push(MaterialCaseSummary {
            material_id: m.id.clone(),
            material_name: m.name.clone(),
            is_primary: mi == 0,
            elements: counts[mi],
            volume_mm3: vol,
            mass_g,
            e_mpa: m.e,
            nu: m.nu,
            yield_mpa: m.yield_strength,
            max_vm_elem: vm,
            safety_factor: sf,
            max_displacement: max_disp,
            max_uz,
        });
    }
    out
}

/// Evaluate closed-form Hertzian line or spherical-point bearing contact & brinelling checks
/// (`hertz` statements) for `case_name`.
pub fn evaluate_hertz_contacts(
    doc: &Document,
    case_name: &str,
) -> Result<Vec<HertzContactReport>, SetupError> {
    let mut out = Vec::new();
    for hc in &doc.hertz_contacts {
        if !hc.case.is_empty()
            && !hc.case.eq_ignore_ascii_case(case_name)
            && !case_name.contains(&hc.case)
        {
            continue;
        }
        let target_id = if hc.mat.is_empty() || hc.mat == "part" {
            &doc.material
        } else {
            &hc.mat
        };
        let tmat = materials::find(doc, target_id).ok_or_else(|| {
            SetupError(format!(
                "unknown material '{target_id}' on hertz '{}'",
                hc.id
            ))
        })?;
        let imat = materials::find(doc, &hc.indenter).ok_or_else(|| {
            SetupError(format!(
                "unknown indenter material '{}' on hertz '{}'",
                hc.indenter, hc.id
            ))
        })?;
        let denom = (1.0 - imat.nu * imat.nu) / imat.e.max(1e-12)
            + (1.0 - tmat.nu * tmat.nu) / tmat.e.max(1e-12);
        let e_star = 1.0 / denom.max(1e-18);
        let r = hc.r.max(1e-9);
        let f_nom = hc.force.max(0.0);
        let wedge = hc.wedge.max(1e-9);
        let f_wedge = f_nom * wedge;
        let line_len = hc
            .hole_r
            .map(|hr| 2.0 * std::f64::consts::PI * hr.max(1e-9))
            .or_else(|| hc.length.map(|l| l.max(1e-9)));
        let (mode, p0, p0_wedge, half_w) = if let Some(len) = line_len {
            let fp_nom = f_nom / len;
            let fp_wedge = f_wedge / len;
            let p0 = (fp_nom * e_star / (std::f64::consts::PI * r)).sqrt();
            let p0_w = (fp_wedge * e_star / (std::f64::consts::PI * r)).sqrt();
            let b = (4.0 * fp_nom * r / (std::f64::consts::PI * e_star)).sqrt();
            ("line".to_string(), p0, p0_w, b)
        } else {
            let a = (3.0 * f_nom * r / (4.0 * e_star)).cbrt();
            let p0 =
                (6.0 * f_nom * e_star * e_star / (std::f64::consts::PI.powi(3) * r * r)).cbrt();
            let p0_w =
                (6.0 * f_wedge * e_star * e_star / (std::f64::consts::PI.powi(3) * r * r)).cbrt();
            ("point".to_string(), p0, p0_w, a)
        };
        let yield_sf = if p0_wedge > 1e-12 {
            tmat.yield_strength / p0_wedge
        } else {
            1e9
        };
        let brinell_sf = if p0_wedge > 1e-12 {
            1.6 * tmat.yield_strength / p0_wedge
        } else {
            1e9
        };
        out.push(HertzContactReport {
            id: hc.id.clone(),
            mode,
            target_material_id: tmat.id.clone(),
            target_material_name: tmat.name.clone(),
            indenter_material_id: imat.id.clone(),
            r_mm: r,
            contact_length_mm: line_len,
            force_n: f_nom,
            wedge,
            e_star_mpa: e_star,
            half_width_or_radius_mm: half_w,
            p0_mpa: p0,
            p0_wedge_mpa: p0_wedge,
            target_yield_mpa: tmat.yield_strength,
            yield_sf,
            brinell_sf,
            brinells: p0_wedge > tmat.yield_strength,
        });
    }
    Ok(out)
}

/// Load case names in document order (loads without a case name share "Load 1").
pub fn case_names(doc: &Document) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for l in &doc.loads {
        if !names.contains(&l.case) {
            names.push(l.case.clone());
        }
    }
    names
}

/// Element size for a target DOF count, from the solid's bounding box and an estimated fill.
/// P2 on a BCC lattice gives about 48·V/h³ DOFs.
pub fn size_for_dofs(volume: f64, dofs: usize) -> f64 {
    (48.0 * volume / dofs as f64).cbrt()
}

/// Von Mises at each element centroid. The centroid of a reference tetrahedron is the average
/// of its four corners, [0.25; 3].
pub fn elem_von_mises(mesh: &P2Mesh, u: &[f64], young: &[f64], poisson: f64) -> Vec<f64> {
    (0..mesh.tets.len())
        .map(|e| von_mises(&element_stress(mesh, u, e, young[e], poisson, [0.25; 3])))
        .collect()
}

/// The most compressive principal stress at each element centroid (0 when the tensor has
/// no compressive component) — the element buckling indicator reads. Twin of
/// [`elem_von_mises`] with the same centroid statistic.
pub fn elem_min_compress_principal(
    mesh: &P2Mesh,
    u: &[f64],
    young: &[f64],
    poisson: f64,
) -> Vec<f64> {
    (0..mesh.tets.len())
        .map(|e| min_compressive(&element_stress(mesh, u, e, young[e], poisson, [0.25; 3])))
        .collect()
}

/// [`elem_von_mises`] routed by material: cubic elements read the cubic kernel's tensor.
pub fn elem_von_mises_mat(mesh: &P2Mesh, u: &[f64], mat: &Material) -> Vec<f64> {
    (0..mesh.tets.len())
        .map(|e| {
            von_mises(&fieldsmith_solve::element_stress_mat(
                mesh, u, e, mat, [0.25; 3],
            ))
        })
        .collect()
}

/// [`elem_min_compress_principal`] routed by material.
pub fn elem_min_compress_principal_mat(mesh: &P2Mesh, u: &[f64], mat: &Material) -> Vec<f64> {
    (0..mesh.tets.len())
        .map(|e| {
            min_compressive(&fieldsmith_solve::element_stress_mat(
                mesh, u, e, mat, [0.25; 3],
            ))
        })
        .collect()
}

/// [`elem_min_compress_principal`] for a thermal case: the elastic-thermal tensor's
/// most compressive principal (same thermal term [`elem_von_mises_thermal`] subtracts).
pub fn elem_min_compress_principal_thermal(
    mesh: &P2Mesh,
    u: &[f64],
    young: &[f64],
    poisson: f64,
    alpha: f64,
    dt: &[f64],
) -> Vec<f64> {
    use fenics_element::{FiniteElement, P2Tetrahedron};
    let phi = P2Tetrahedron.evaluate_basis(&[0.25, 0.25, 0.25]);
    (0..mesh.tets.len())
        .map(|e| {
            let t = &mesh.tets[e];
            let dt_c: f64 = t
                .iter()
                .zip(phi.iter())
                .map(|(&n, p)| dt[n as usize] * p)
                .sum();
            let s = element_stress_thermal(mesh, u, e, young[e], poisson, alpha, dt_c, [0.25; 3]);
            min_compressive(&s)
        })
        .collect()
}

/// [`elem_von_mises`] for a thermal case: the elastic stress with the thermal term
/// subtracted ([`element_stress_thermal`]), ΔT at the centroid evaluated from the nodal
/// temperature field.
pub fn elem_von_mises_thermal(
    mesh: &P2Mesh,
    u: &[f64],
    young: &[f64],
    poisson: f64,
    alpha: f64,
    dt: &[f64],
) -> Vec<f64> {
    elem_stress_thermal(mesh, u, young, poisson, alpha, dt)
        .iter()
        .map(von_mises)
        .collect()
}

/// Element-centroid stress tensor for each element (`xi = [0.25; 3]`), isotropic.
pub fn elem_stress(mesh: &P2Mesh, u: &[f64], young: &[f64], poisson: f64) -> Vec<Stress> {
    (0..mesh.tets.len())
        .map(|e| element_stress(mesh, u, e, young[e], poisson, [0.25; 3]))
        .collect()
}

/// Element-centroid stress tensor routed by material (cubic elements use the cubic kernel).
pub fn elem_stress_mat(mesh: &P2Mesh, u: &[f64], mat: &Material) -> Vec<Stress> {
    (0..mesh.tets.len())
        .map(|e| fieldsmith_solve::element_stress_mat(mesh, u, e, mat, [0.25; 3]))
        .collect()
}

/// Element-centroid stress tensor for a thermal case (`element_stress_thermal` at `[0.25; 3]`).
pub fn elem_stress_thermal(
    mesh: &P2Mesh,
    u: &[f64],
    young: &[f64],
    poisson: f64,
    alpha: f64,
    dt: &[f64],
) -> Vec<Stress> {
    use fenics_element::{FiniteElement, P2Tetrahedron};
    let phi = P2Tetrahedron.evaluate_basis(&[0.25, 0.25, 0.25]);
    (0..mesh.tets.len())
        .map(|e| {
            let t = &mesh.tets[e];
            let dt_c: f64 = t
                .iter()
                .zip(phi.iter())
                .map(|(&n, p)| dt[n as usize] * p)
                .sum();
            element_stress_thermal(mesh, u, e, young[e], poisson, alpha, dt_c, [0.25; 3])
        })
        .collect()
}

/// Multi-material [`elem_stress_thermal`]: one thermal expansion coefficient
/// `alpha_elem[e]` per element (V53).
pub fn elem_stress_thermal_multi(
    mesh: &P2Mesh,
    u: &[f64],
    young: &[f64],
    poisson: f64,
    alpha_elem: &[f64],
    dt: &[f64],
) -> Vec<Stress> {
    use fenics_element::{FiniteElement, P2Tetrahedron};
    let phi = P2Tetrahedron.evaluate_basis(&[0.25, 0.25, 0.25]);
    (0..mesh.tets.len())
        .map(|e| {
            let t = &mesh.tets[e];
            let dt_c: f64 = t
                .iter()
                .zip(phi.iter())
                .map(|(&n, p)| dt[n as usize] * p)
                .sum();
            element_stress_thermal(
                mesh,
                u,
                e,
                young[e],
                poisson,
                alpha_elem[e],
                dt_c,
                [0.25; 3],
            )
        })
        .collect()
}

/// Populate `peel_nodal`, `peel_elem`, and `max_layer_peel` on a solved `CaseResult`
/// for build axis `b_hat` and inter-layer strengths `(yield_z, shear_z)`.
pub fn populate_case_peel(case: &mut CaseResult, b_hat: [f64; 3], yield_z: f64, shear_z: f64) {
    case.peel_nodal = case
        .stress
        .iter()
        .map(|s| layer_peel_utilization(s, b_hat, yield_z, shear_z))
        .collect();
    case.peel_elem = case
        .stress_elem
        .iter()
        .map(|s| layer_peel_utilization(s, b_hat, yield_z, shear_z))
        .collect();
    case.max_layer_peel = case.peel_elem.iter().copied().fold(0.0, f64::max);
}

/// Sweep build orientations `(theta_deg, phi_deg)` over the upper hemisphere
/// (`theta ∈ {0°, 15°, …, 90°}`, `phi ∈ {0°, 30°, …, 330°}`) across `cases` to find the
/// build orientation that minimizes and maximizes peak element-centroid layer-peel
/// utilization (`(best_angles, min_peak, worst_angles, max_peak)`).
pub fn sweep_build_orientations(
    cases: &[CaseResult],
    yield_z: f64,
    shear_z: f64,
    class: Option<&[u8]>,
) -> ([f64; 2], f64, [f64; 2], f64) {
    if cases.is_empty() || yield_z <= 0.0 || shear_z <= 0.0 {
        return ([0.0, 0.0], 0.0, [0.0, 0.0], 0.0);
    }
    let mut best_ang = [0.0, 0.0];
    let mut best_val = f64::INFINITY;
    let mut worst_ang = [0.0, 0.0];
    let mut worst_val = 0.0_f64;
    for ti in 0..=6 {
        let theta = (ti as f64) * 15.0;
        let phi_steps = if ti == 0 { 1 } else { 12 };
        for pi in 0..phi_steps {
            let phi = (pi as f64) * 30.0;
            let b_hat = crate::overhang::build_axis_from_angles(theta, phi);
            let mut peak = 0.0_f64;
            for c in cases {
                for (e, s) in c.stress_elem.iter().enumerate() {
                    if let Some(cls) = class {
                        if cls.get(e).copied() == Some(crate::fill::CLASS_VOID) {
                            continue;
                        }
                    }
                    let u = layer_peel_utilization(s, b_hat, yield_z, shear_z);
                    if u > peak {
                        peak = u;
                    }
                }
            }
            if peak < best_val {
                best_val = peak;
                best_ang = [theta, phi];
            }
            if peak > worst_val || worst_val == 0.0 {
                worst_val = peak;
                worst_ang = [theta, phi];
            }
        }
    }
    if !best_val.is_finite() {
        best_val = 0.0;
    }
    (best_ang, best_val, worst_ang, worst_val)
}

/// Support constraints as a per-node bit mask: bit 0/1/2 = x/y/z fixed. Shared by the solid and
/// graded-fill solve paths, and by the verifier's resolved-model runs (same document semantics
/// on a different mesh).
pub fn fixed_mask(
    doc: &Document,
    mesh: &P2Mesh,
    facets: &[Facet],
    h: f64,
) -> Result<Vec<u8>, SetupError> {
    let mut fixed = vec![0u8; mesh.nodes.len()];
    for s in &doc.supports {
        // Exact-only: a support pin must land on nodes the field agrees are immovable; the
        // second pass pins off-carrier chime nodes and contradicts the exact solution (V20).
        let fs = region_facets_exact(doc, &s.region, mesh, facets, h)?;
        if fs.is_empty() {
            return Err(SetupError(format!(
                "support '{}': region '{}' does not touch the part's surface",
                s.id, s.region
            )));
        }
        let mask = (s.fixed[0] as u8) | (s.fixed[1] as u8) << 1 | (s.fixed[2] as u8) << 2;
        for &fi in &fs {
            for &n in &facets[fi].nodes {
                fixed[n as usize] |= mask;
            }
        }
    }
    // In multi-body assemblies or coarse voxelizations where a sub-volume is either
    // completely disconnected or attached only by a 1-vertex point hinge or 1-edge pin
    // hinge (sharing no 3-vertex triangular face with the supported structure), group
    // tetrahedra into face-connected 3D solid components and pin any component that has
    // no supported face. This eliminates both floating rigid-body modes and edge/vertex
    // hinge mechanisms while leaving every face-connected supported solid untouched.
    if fixed.iter().any(|&m| m != 0) && !mesh.tets.is_empty() {
        let nt = mesh.tets.len();
        let mut parent: Vec<usize> = (0..nt).collect();
        fn find(parent: &mut [usize], mut x: usize) -> usize {
            while parent[x] != x {
                let p = parent[x];
                parent[x] = parent[p];
                x = p;
            }
            x
        }
        let mut face_owner: std::collections::HashMap<[u32; 3], usize> =
            std::collections::HashMap::with_capacity(nt * 2);
        const TET_FACES: [[usize; 3]; 4] = [[0, 1, 2], [0, 1, 3], [0, 2, 3], [1, 2, 3]];
        for (ei, tet) in mesh.tets.iter().enumerate() {
            for f in TET_FACES {
                let mut key = [tet[f[0]], tet[f[1]], tet[f[2]]];
                key.sort_unstable();
                if let Some(&other) = face_owner.get(&key) {
                    let r1 = find(&mut parent, ei);
                    let r2 = find(&mut parent, other);
                    if r1 != r2 {
                        parent[r2] = r1;
                    }
                } else {
                    face_owner.insert(key, ei);
                }
            }
        }
        let mut comp_supported = vec![false; nt];
        for (ei, tet) in mesh.tets.iter().enumerate() {
            let has_supported_face = TET_FACES
                .iter()
                .any(|f| f.iter().all(|&j| fixed[tet[j] as usize] != 0));
            if has_supported_face {
                let r = find(&mut parent, ei);
                comp_supported[r] = true;
            }
        }
        if comp_supported.iter().any(|&s| s) {
            for (ei, tet) in mesh.tets.iter().enumerate() {
                let r = find(&mut parent, ei);
                if !comp_supported[r] {
                    for &v in tet {
                        fixed[v as usize] = 0b111;
                    }
                }
            }
        }
    }
    Ok(fixed)
}

/// Provenance of one load's application: how the function or vector became nodal loads.
/// Resultant and moment are integrated over the region's facets with the traction
/// actually applied (after any `total=` rescale); moment is about the document origin.
/// `fit_*` numbers exist only for distributed loads; `unscaled`/`scale` are the
/// resultant along the load's own direction before/after rescale (for Force and
/// Pressure loads: the resultant's magnitude, scale always 1).
#[derive(Clone, Debug, Serialize)]
pub struct LoadReport {
    pub id: String,
    pub region: String,
    pub facets: usize,
    pub resultant: [f64; 3],
    pub moment: [f64; 3],
    pub unscaled: f64,
    pub scale: f64,
    pub fit_rms: Option<f64>,
    pub fit_extent: Option<f64>,
}

/// Nodal force vector for one load case, plus the per-load provenance: uniform traction
/// over the case's facets (corners 0, each midside a/3) or a distributed density
/// evaluated at facet centroids. Shared by the solid and graded-fill solve paths, and
/// by the verifier's resolved-model runs.
/// The load builder's output: the nodal force vector, the per-load reports, and the
/// prescribed per-facet constant tractions (keyed by the exact f64 bits of the facet's
/// three corner node positions, sorted) — the recovery's boundary classification data.
pub type CaseLoads = (
    Vec<f64>,
    Vec<LoadReport>,
    std::collections::HashMap<[u64; 9], V3>,
);

pub(crate) type RegionLookup<'a> = dyn Fn(&str) -> Result<Vec<usize>, SetupError> + 'a;

pub fn case_force_report(
    doc: &Document,
    mesh: &P2Mesh,
    facets: &[Facet],
    name: &str,
    h: f64,
) -> Result<CaseLoads, SetupError> {
    case_force_report_with_regions(doc, mesh, facets, name, h, None)
}

pub(crate) fn case_force_report_with_regions(
    doc: &Document,
    mesh: &P2Mesh,
    facets: &[Facet],
    name: &str,
    h: f64,
    exact_lookup: Option<&RegionLookup<'_>>,
) -> Result<CaseLoads, SetupError> {
    let mut force = vec![0.0; mesh.nodes.len() * 3];
    let mut reports = Vec::new();
    let mut prescribed: std::collections::HashMap<[u64; 9], V3> = std::collections::HashMap::new();
    for l in doc.loads.iter().filter(|l| l.case == name) {
        // Exact-only: traction integrates over the claimed facets' real area, and chime
        // facets the second pass would add (with their mesh-chord area) belong to no
        // carrier the load names; loads are data at exact carriers like constraints are.
        let fs = match exact_lookup {
            Some(lookup) => lookup(&l.region)?,
            None => region_facets_exact(doc, &l.region, mesh, facets, h)?,
        };
        if fs.is_empty() {
            return Err(SetupError(format!(
                "load '{}': region '{}' does not touch the part's surface",
                l.id, l.region
            )));
        }
        let area: f64 = fs.iter().map(|&i| facets[i].area(mesh)).sum();
        // The distributed arm: compile, fit the face frame, choose the direction, spot
        // a zero or divergent resultant before nodal loads are built.
        /// The distributed arm's pre-computed bits for one load.
        struct Dist {
            d: [f64; 3],
            scale: f64,
            frame: regions::FaceFrame,
            q: Vec<f64>,
            unscaled: f64,
        }
        let dist: Option<Dist> = match &l.kind {
            LoadKind::Distributed { expr, dir, total } => {
                let lets: Vec<(String, f64)> =
                    doc.lets.iter().map(|l| (l.name.clone(), l.value)).collect();
                let f = LoadFn::compile_with_lets(expr, &lets)
                    .map_err(|e| SetupError(format!("load '{}': fn: {e}", l.id)))?;
                let frame = face_frame(mesh, facets, &fs);
                if frame.rms > regions::FACE_FRAME_RMS_FRACTION * frame.extent {
                    return Err(SetupError(format!(
                        "load '{}': region '{}' curves away from its fitted plane (fit RMS \
                         {:.3} mm over a {:.3} mm extent, the bound is {:.0} %); label a \
                         flatter patch or set the load with dir=",
                        l.id,
                        l.region,
                        frame.rms,
                        frame.extent,
                        regions::FACE_FRAME_RMS_FRACTION * 100.0
                    )));
                }
                let d = match dir {
                    LoadDir::Global { v } => *v,
                    LoadDir::Local { v } => [
                        v[0] * frame.x[0] + v[1] * frame.y[0] + v[2] * frame.n[0],
                        v[0] * frame.x[1] + v[1] * frame.y[1] + v[2] * frame.n[1],
                        v[0] * frame.x[2] + v[1] * frame.y[2] + v[2] * frame.n[2],
                    ],
                };
                let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                if len == 0.0 {
                    return Err(SetupError(format!(
                        "load '{}': the direction is the zero vector",
                        l.id
                    )));
                }
                let d = d.map(|c| c / len);
                // Density at each facet's centroid in face-local coordinates.
                let mut q = Vec::<f64>::with_capacity(fs.len());
                for &fi in &fs {
                    let c = facets[fi].centroid(mesh);
                    let lx = (c[0] - frame.origin[0]) * frame.x[0]
                        + (c[1] - frame.origin[1]) * frame.x[1]
                        + (c[2] - frame.origin[2]) * frame.x[2];
                    let ly = (c[0] - frame.origin[0]) * frame.y[0]
                        + (c[1] - frame.origin[1]) * frame.y[1]
                        + (c[2] - frame.origin[2]) * frame.y[2];
                    let v = f.eval(lx, ly);
                    if !v.is_finite() {
                        return Err(SetupError(format!(
                            "load '{}': the density is not finite at facet {}'s centroid \
                             (x = {:.3}, y = {:.3} mm on the face; world ({:.3}, {:.3}, {:.3}) mm); \
                             the fn diverges or divides by zero there",
                            l.id, fi, lx, ly, c[0], c[1], c[2]
                        )));
                    }
                    q.push(v);
                }
                let unscaled: f64 = fs
                    .iter()
                    .zip(&q)
                    .map(|(&fi, v)| *v * facets[fi].area(mesh))
                    .sum();
                let scale = match total {
                    None => 1.0,
                    Some(target) => {
                        // Near-cancellation: Σ|q|·A dwarfs Σq·A means the function has a
                        // spread it cannot rescale to a stated resultant without an
                        // unbounded factor. Bound: the signed resultant must be at least
                        // 1 % of the density's total absolute weight.
                        let rabs: f64 = fs
                            .iter()
                            .zip(&q)
                            .map(|(&fi, v)| v.abs() * facets[fi].area(mesh))
                            .sum();
                        if *target == 0.0 {
                            return Err(SetupError(format!(
                                "load '{}': total=0 makes the load vanish — give the \
                                 intended resultant in N",
                                l.id
                            )));
                        }
                        if unscaled.abs() < 0.01 * rabs {
                            return Err(SetupError(format!(
                                "load '{id}': total={target} N cannot rescale: the function's \
                                 resultant along the stated direction almost cancels \
                                 ({unscaled} N against {rabs} N of density; the bound \
                                 is 1 %) — write the sign sense into the fn",
                                id = l.id
                            )));
                        }
                        target / unscaled
                    }
                };
                Some(Dist {
                    d,
                    scale,
                    frame,
                    q,
                    unscaled,
                })
            }
            _ => None,
        };
        let mut resultant = [0.0f64; 3];
        let mut moment = [0.0f64; 3];
        // Pre-compute split-axis preload geometry when `axis != [0, 0, 0]`.
        let preload_split: Option<([f64; 3], [f64; 3], f64, f64)> = match l.kind {
            LoadKind::Preload { axis, .. } if axis != [0.0; 3] => {
                let len = (axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2]).sqrt();
                if len == 0.0 {
                    return Err(SetupError(format!(
                        "load '{}': preload axis is the zero vector",
                        l.id
                    )));
                }
                let ahat = axis.map(|c| c / len);
                let mut c_mean = [0.0f64; 3];
                for &fi in &fs {
                    let fc = facets[fi].centroid(mesh);
                    let fa = facets[fi].area(mesh);
                    for k in 0..3 {
                        c_mean[k] += fa * fc[k];
                    }
                }
                for c in &mut c_mean {
                    *c /= area;
                }
                let mut a_pos = 0.0f64;
                let mut a_neg = 0.0f64;
                for &fi in &fs {
                    let fc = facets[fi].centroid(mesh);
                    let fa = facets[fi].area(mesh);
                    let proj = (fc[0] - c_mean[0]) * ahat[0]
                        + (fc[1] - c_mean[1]) * ahat[1]
                        + (fc[2] - c_mean[2]) * ahat[2];
                    if proj >= 0.0 {
                        a_pos += fa;
                    } else {
                        a_neg += fa;
                    }
                }
                Some((ahat, c_mean, a_pos, a_neg))
            }
            _ => None,
        };
        let spatial_pressure: Option<SpatialFn> = match &l.kind {
            LoadKind::Pressure {
                expr: Some(src), ..
            } => {
                let lets: Vec<(String, f64)> = doc
                    .lets
                    .iter()
                    .map(|lv| (lv.name.clone(), lv.value))
                    .collect();
                Some(
                    SpatialFn::compile_with_lets(src, &lets)
                        .map_err(|e| SetupError(format!("load '{}': pressure_fn: {e}", l.id)))?,
                )
            }
            _ => None,
        };
        for (i, &fi) in fs.iter().enumerate() {
            let fct = &facets[fi];
            let a = fct.area(mesh);
            if let Some(ref pfn) = spatial_pressure {
                let n_out = fct.normal(mesh);
                let (nodal_f, f_facet, m_facet) =
                    element_pressure_spatial(mesh, &fct.nodes, n_out, |x_gp| Ok(pfn.eval(x_gp)))
                        .map_err(|e| SetupError(format!("load '{}': pressure_fn: {e}", l.id)))?;
                let t_mean = if a > 0.0 {
                    f_facet.map(|c| c / a)
                } else {
                    [0.0; 3]
                };
                let mut key: Vec<u64> = fct.nodes[..3]
                    .iter()
                    .map(|&n| mesh.nodes[n as usize])
                    .flat_map(|p| p.map(|c| c.to_bits()))
                    .collect();
                key.sort_unstable();
                let mut key2 = [0u64; 9];
                key2.copy_from_slice(&key);
                prescribed.insert(key2, t_mean);
                for (a_loc, &n) in fct.nodes.iter().enumerate() {
                    for c in 0..3 {
                        force[3 * n as usize + c] += nodal_f[a_loc][c];
                    }
                }
                for c in 0..3 {
                    resultant[c] += f_facet[c];
                    moment[c] += m_facet[c];
                }
                continue;
            }
            let t = match &dist {
                Some(dz) => {
                    let v = dz.q[i] * dz.scale;
                    dz.d.map(|c| v * c)
                }
                None => match l.kind {
                    LoadKind::Force { vector } => vector.map(|c| c / area),
                    LoadKind::Pressure { mpa, .. } => fct.normal(mesh).map(|c| -mpa * c),
                    LoadKind::Preload { newtons, .. } => match preload_split {
                        Some((ahat, c_mean, a_pos, a_neg))
                            if a_pos > 1e-6 * area && a_neg > 1e-6 * area =>
                        {
                            let fc = fct.centroid(mesh);
                            let proj = (fc[0] - c_mean[0]) * ahat[0]
                                + (fc[1] - c_mean[1]) * ahat[1]
                                + (fc[2] - c_mean[2]) * ahat[2];
                            if proj >= 0.0 {
                                ahat.map(|c| -(newtons / a_pos) * c)
                            } else {
                                ahat.map(|c| (newtons / a_neg) * c)
                            }
                        }
                        Some((ahat, _, _, _)) => ahat.map(|c| -(newtons / area) * c),
                        None => fct.normal(mesh).map(|c| -(newtons / area) * c),
                    },
                    LoadKind::Distributed { .. } => unreachable!("dist is Some here"),
                },
            };
            // The facet's constant traction, recorded for the certified recovery's
            // boundary classification (exact-f64 bit key of the corner node positions;
            // the nodes are shared with the solve's mesh, so the bits are identical).
            let mut key: Vec<u64> = fct.nodes[..3]
                .iter()
                .map(|&n| mesh.nodes[n as usize])
                .flat_map(|p| p.map(|c| c.to_bits()))
                .collect();
            key.sort_unstable();
            let mut key2 = [0u64; 9];
            key2.copy_from_slice(&key);
            prescribed.insert(key2, t);
            // Uniform traction on a 6-node triangle: corners 0, each midside a/3.
            for &n in &fct.nodes[3..] {
                for c in 0..3 {
                    force[3 * n as usize + c] += t[c] * a / 3.0;
                }
                let _ = n;
            }
            for c in 0..3 {
                resultant[c] += t[c] * a;
            }
            // Moment of the traction about the document origin: r × F_t.
            let c = fct.centroid(mesh);
            let f3 = t.map(|v| v * a);
            let m = [
                c[1] * f3[2] - c[2] * f3[1],
                c[2] * f3[0] - c[0] * f3[2],
                c[0] * f3[1] - c[1] * f3[0],
            ];
            for k in 0..3 {
                moment[k] += m[k];
            }
        }
        let report = match &dist {
            Some(dz) => LoadReport {
                id: l.id.clone(),
                region: l.region.clone(),
                facets: fs.len(),
                resultant,
                moment,
                unscaled: dz.unscaled,
                scale: dz.scale,
                fit_rms: Some(dz.frame.rms),
                fit_extent: Some(dz.frame.extent),
            },
            None => {
                let mag = match l.kind {
                    LoadKind::Preload { newtons, .. } => newtons.abs(),
                    _ => {
                        (resultant[0].powi(2) + resultant[1].powi(2) + resultant[2].powi(2)).sqrt()
                    }
                };
                LoadReport {
                    id: l.id.clone(),
                    region: l.region.clone(),
                    facets: fs.len(),
                    resultant,
                    moment,
                    unscaled: mag,
                    scale: 1.0,
                    fit_rms: None,
                    fit_extent: None,
                }
            }
        };
        reports.push(report);
    }
    Ok((force, reports, prescribed))
}

/// Nodal force vector for one load case. Verifier-resolved runs and simple callers use
/// this; the analyse and graded paths use `case_force_report` for provenance.
pub fn case_force(
    doc: &Document,
    mesh: &P2Mesh,
    facets: &[Facet],
    name: &str,
    h: f64,
) -> Result<Vec<f64>, SetupError> {
    case_force_report(doc, mesh, facets, name, h).map(|(f, _, _)| f)
}

/// Nodal Dirichlet map for one thermal case: every P2 node on a temperature statement's
/// facets holds the statement's value; nodes no statement reaches stay insulated (the
/// natural boundary condition of the Laplace solve). A region that does not touch the
/// surface, and two statements in one case meeting on a shared surface node with
/// different values, are named setup errors — a node cannot carry both temperatures.
pub fn case_temperatures(
    doc: &Document,
    mesh: &P2Mesh,
    facets: &[Facet],
    name: &str,
    h: f64,
) -> Result<Vec<Option<f64>>, SetupError> {
    case_temperatures_with_regions(doc, mesh, facets, name, h, None)
}

pub(crate) fn case_temperatures_with_regions(
    doc: &Document,
    mesh: &P2Mesh,
    facets: &[Facet],
    name: &str,
    h: f64,
    region_lookup: Option<&RegionLookup<'_>>,
) -> Result<Vec<Option<f64>>, SetupError> {
    let mut d: Vec<Option<f64>> = vec![None; mesh.nodes.len()];
    let mut owner: Vec<Option<(String, bool)>> = vec![None; mesh.nodes.len()];
    let lets: Vec<(String, f64)> = doc
        .lets
        .iter()
        .map(|lv| (lv.name.clone(), lv.value))
        .collect();
    for t in doc.temperatures.iter().filter(|t| t.case == name) {
        let fs = match region_lookup {
            Some(lookup) => lookup(&t.region)?,
            None => region_facets(doc, &t.region, mesh, facets, h)?,
        };
        if fs.is_empty() {
            return Err(SetupError(format!(
                "temperature '{}': region '{}' does not touch the part's surface",
                t.id, t.region
            )));
        }
        let t_fn = match &t.expr {
            Some(src) => Some(
                SpatialFn::compile_with_lets(src, &lets)
                    .map_err(|e| SetupError(format!("temperature '{}': temp_fn: {e}", t.id)))?,
            ),
            None => None,
        };
        for &fi in &fs {
            for &n in &facets[fi].nodes {
                let n = n as usize;
                let p = mesh.nodes[n];
                let val = match &t_fn {
                    Some(f) => {
                        let v = f.eval(p);
                        if !v.is_finite() {
                            return Err(SetupError(format!(
                                "temperature '{}': temp_fn is not finite at ({:.3}, {:.3}, {:.3}) mm (got {v})",
                                t.id, p[0], p[1], p[2]
                            )));
                        }
                        v
                    }
                    None => t.celsius,
                };
                let is_spatial = t_fn.is_some();
                if let (Some((prev, prev_spatial)), Some(prev_v)) = (&owner[n], d[n]) {
                    let clash = if *prev_spatial || is_spatial {
                        (prev_v - val).abs() > 1e-9
                    } else {
                        prev_v != val
                    };
                    if prev != &t.id && clash {
                        return Err(SetupError(format!(
                            "temperatures '{prev}' and '{}' meet at shared surface nodes \
                             but hold different values ({prev_v} °C and {val} °C) — a node \
                             cannot carry both temperatures in one thermal case",
                            t.id
                        )));
                    }
                }
                owner[n] = Some((t.id.clone(), is_spatial));
                d[n] = Some(val);
            }
        }
    }
    Ok(d)
}

/// Robin bands for one thermal case: every convection statement named for the case
/// resolves its region to surface facets ([`RobinBc`]). A region that does not touch the
/// surface is a setup error, the same naming as temperatures. Temperature statements may
/// sit on the same regions — their Dirichlet lift overrides the convective values there,
/// which is the intended hot-wall-plus-coolant combination.
pub fn case_convections(
    doc: &Document,
    mesh: &P2Mesh,
    facets: &[Facet],
    name: &str,
    h: f64,
) -> Result<Vec<RobinBc>, SetupError> {
    let (uniform, spatial) = case_convections_all(doc, mesh, facets, name, h)?;
    if !spatial.is_empty() {
        return Err(SetupError(
            "case_convections called on a case with spatial h_fn/tinf_fn; use case_convections_all"
                .into(),
        ));
    }
    Ok(uniform)
}

/// Uniform and world-space Robin bands for one thermal case. When `h_expr` and
/// `t_inf_expr` are both `None`, the statement pushes a uniform [`RobinBc`], preserving
/// bit-for-bit identity on existing cases.
pub fn case_convections_all(
    doc: &Document,
    mesh: &P2Mesh,
    facets: &[Facet],
    name: &str,
    h: f64,
) -> Result<(Vec<RobinBc>, Vec<SpatialRobinBc<'static>>), SetupError> {
    case_convections_all_with_regions(doc, mesh, facets, name, h, None)
}

pub(crate) fn case_convections_all_with_regions(
    doc: &Document,
    mesh: &P2Mesh,
    facets: &[Facet],
    name: &str,
    h: f64,
    region_lookup: Option<&RegionLookup<'_>>,
) -> Result<(Vec<RobinBc>, Vec<SpatialRobinBc<'static>>), SetupError> {
    let mut uniform = Vec::new();
    let mut spatial = Vec::new();
    let lets: Vec<(String, f64)> = doc
        .lets
        .iter()
        .map(|lv| (lv.name.clone(), lv.value))
        .collect();
    for c in doc.convections.iter().filter(|c| c.case == name) {
        let fs = match region_lookup {
            Some(lookup) => lookup(&c.region)?,
            None => region_facets(doc, &c.region, mesh, facets, h)?,
        };
        if fs.is_empty() {
            return Err(SetupError(format!(
                "convection '{}': region '{}' does not touch the part's surface",
                c.id, c.region
            )));
        }
        let facet_nodes: Vec<[u32; 6]> = fs.iter().map(|&i| facets[i].nodes).collect();
        if c.h_expr.is_none() && c.t_inf_expr.is_none() {
            uniform.push(RobinBc {
                h: c.h,
                t_inf: c.t_inf,
                facets: facet_nodes,
            });
        } else {
            let h_fn = match &c.h_expr {
                Some(src) => Some(
                    SpatialFn::compile_with_lets(src, &lets)
                        .map_err(|e| SetupError(format!("convection '{}': h_fn: {e}", c.id)))?,
                ),
                None => None,
            };
            let tinf_fn = match &c.t_inf_expr {
                Some(src) => Some(
                    SpatialFn::compile_with_lets(src, &lets)
                        .map_err(|e| SetupError(format!("convection '{}': tinf_fn: {e}", c.id)))?,
                ),
                None => None,
            };
            let h_const = c.h;
            let t_inf_const = c.t_inf;
            spatial.push(SpatialRobinBc {
                facets: facet_nodes,
                eval: Box::new(move |p| {
                    let hv = h_fn.as_ref().map_or(h_const, |f| f.eval(p));
                    let tv = tinf_fn.as_ref().map_or(t_inf_const, |f| f.eval(p));
                    Ok((hv, tv))
                }),
            });
        }
    }
    Ok((uniform, spatial))
}

/// Prescribed heat-flux bands for one thermal case: every heatflux statement named for
/// the case resolves its region to surface facets ([`HeatFluxBc`]), the same naming as
/// convections. Flux bands only add to the right-hand side, so two of them on one
/// region superpose legally — unlike convections, there is no per-region value to
/// conflict.
pub fn case_heat_fluxes(
    doc: &Document,
    mesh: &P2Mesh,
    facets: &[Facet],
    name: &str,
    h: f64,
) -> Result<Vec<HeatFluxBc>, SetupError> {
    let (uniform, spatial) = case_heat_fluxes_all(doc, mesh, facets, name, h)?;
    if !spatial.is_empty() {
        return Err(SetupError(
            "case_heat_fluxes called on a case with spatial q_fn; use case_heat_fluxes_all".into(),
        ));
    }
    Ok(uniform)
}

/// Uniform and world-space heat-flux bands for one thermal case.
pub fn case_heat_fluxes_all(
    doc: &Document,
    mesh: &P2Mesh,
    facets: &[Facet],
    name: &str,
    h: f64,
) -> Result<(Vec<HeatFluxBc>, Vec<SpatialHeatFluxBc<'static>>), SetupError> {
    case_heat_fluxes_all_with_regions(doc, mesh, facets, name, h, None)
}

pub(crate) fn case_heat_fluxes_all_with_regions(
    doc: &Document,
    mesh: &P2Mesh,
    facets: &[Facet],
    name: &str,
    h: f64,
    region_lookup: Option<&RegionLookup<'_>>,
) -> Result<(Vec<HeatFluxBc>, Vec<SpatialHeatFluxBc<'static>>), SetupError> {
    let mut uniform = Vec::new();
    let mut spatial = Vec::new();
    let lets: Vec<(String, f64)> = doc
        .lets
        .iter()
        .map(|lv| (lv.name.clone(), lv.value))
        .collect();
    for c in doc.heat_fluxes.iter().filter(|c| c.case == name) {
        let fs = match region_lookup {
            Some(lookup) => lookup(&c.region)?,
            None => region_facets(doc, &c.region, mesh, facets, h)?,
        };
        if fs.is_empty() {
            return Err(SetupError(format!(
                "heat flux '{}': region '{}' does not touch the part's surface",
                c.id, c.region
            )));
        }
        let facet_nodes: Vec<[u32; 6]> = fs.iter().map(|&i| facets[i].nodes).collect();
        match &c.expr {
            None => uniform.push(HeatFluxBc {
                q: c.q,
                facets: facet_nodes,
            }),
            Some(src) => {
                let q_fn = SpatialFn::compile_with_lets(src, &lets)
                    .map_err(|e| SetupError(format!("heat flux '{}': q_fn: {e}", c.id)))?;
                spatial.push(SpatialHeatFluxBc {
                    facets: facet_nodes,
                    eval: Box::new(move |p| Ok(q_fn.eval(p))),
                });
            }
        }
    }
    Ok((uniform, spatial))
}

/// Resolve unilateral [`ContactPatch`]es applicable to `case_name` (`c.case.is_empty()` or
/// `c.case == case_name`) onto the 6-node P2 surface facets.
pub fn case_contact_patches(
    doc: &Document,
    mesh: &P2Mesh,
    facets: &[Facet],
    case_name: &str,
    h: f64,
) -> Result<Vec<ContactPatch>, SetupError> {
    case_contact_patches_with_regions(doc, mesh, facets, case_name, h, None)
}

pub(crate) fn case_contact_patches_with_regions(
    doc: &Document,
    mesh: &P2Mesh,
    facets: &[Facet],
    case_name: &str,
    h: f64,
    region_lookup: Option<&RegionLookup<'_>>,
) -> Result<Vec<ContactPatch>, SetupError> {
    let mut out = Vec::new();
    for c in doc
        .contacts
        .iter()
        .filter(|c| c.case.is_empty() || c.case == case_name)
    {
        let fs = match region_lookup {
            Some(lookup) => lookup(&c.region)?,
            None => region_facets(doc, &c.region, mesh, facets, h)?,
        };
        if fs.is_empty() {
            return Err(SetupError(format!(
                "contact '{}': region '{}' does not touch the part's surface",
                c.id, c.region
            )));
        }
        let patch_facets: Vec<ContactFacet> = fs
            .iter()
            .map(|&fi| ContactFacet {
                nodes: facets[fi].nodes,
                normal: c.normal.unwrap_or_else(|| facets[fi].normal(mesh)),
            })
            .collect();
        out.push(ContactPatch {
            id: c.id.clone(),
            region: c.region.clone(),
            k_mpa_mm: c.k,
            gap_mm: c.gap,
            facets: patch_facets,
        });
    }
    Ok(out)
}

/// Solve one mechanical case subject to unilateral [`ContactPatch`]es via 3D P2 Semi-Smooth
/// Newton active-set iteration (`solve_unilateral_contact`), delegating directly to
/// [`run_case`] when `contacts` is empty.
#[allow(clippy::too_many_arguments)]
pub fn run_case_with_contacts(
    mesh: &P2Mesh,
    material: &Material,
    fixed: &[u8],
    force: Vec<f64>,
    contacts: &[ContactPatch],
    name: String,
    equilibrate: bool,
    prescribed: &dyn Fn([V3; 3]) -> Option<V3>,
) -> Result<CaseResult, SetupError> {
    if contacts.is_empty() {
        return run_case(mesh, material, fixed, force, name, equilibrate, prescribed);
    }
    let out = solve_unilateral_contact(
        mesh,
        material,
        fixed,
        &force,
        contacts,
        SolverOptions::default(),
    )
    .map_err(SetupError)?;
    let routed = material.cubic.is_some();
    let (stress, stress_elem) = if routed {
        (
            nodal_stress_mat(mesh, &out.u, material),
            elem_stress_mat(mesh, &out.u, material),
        )
    } else {
        (
            nodal_stress(mesh, &out.u, &material.young, material.poisson),
            elem_stress(mesh, &out.u, &material.young, material.poisson),
        )
    };
    let vm_elem: Vec<f64> = stress_elem.iter().map(von_mises).collect();
    let sigma_min_elem: Vec<f64> = stress_elem.iter().map(min_compressive).collect();
    let vm: Vec<f64> = stress.iter().map(von_mises).collect();
    let max_d = (0..mesh.nodes.len())
        .map(|i| {
            (out.u[3 * i].powi(2) + out.u[3 * i + 1].powi(2) + out.u[3 * i + 2].powi(2)).sqrt()
        })
        .fold(0.0, f64::max);
    Ok(CaseResult {
        name,
        max_von_mises: vm.iter().cloned().fold(0.0, f64::max),
        max_vm_elem: vm_elem.iter().cloned().fold(0.0, f64::max),
        max_displacement: max_d,
        compliance: compliance(&force, &out.u),
        compliance_upper: None,
        u: out.u,
        stress,
        von_mises: vm,
        sigma_min_elem,
        stress_elem,
        plastic_strain_elem: vec![0.0; mesh.tets.len()],
        grad_t_nodal: None,
        peel_nodal: Vec::new(),
        peel_elem: vec![0.0; mesh.tets.len()],
        max_layer_peel: 0.0,
        contact_pressure: out.nodal_pressure_mpa,
        vm_elem,
        solve: out.solve_report,
        load_reports: Vec::new(),
        contact_reports: out.reports,
        material_summaries: Vec::new(),
        hertz_reports: Vec::new(),
        temperature: None,
        conduction: None,
    })
}

/// Solve one case and recover per-node and per-element von Mises with the given per-element
/// moduli. Shared by the solid and graded-fill solve paths, and by the verifier's resolved-model
/// runs.
#[allow(clippy::too_many_arguments)] // the one case call: mesh, moduli, holds, load, name, and the equilibration's inputs
pub fn run_case(
    mesh: &P2Mesh,
    material: &Material,
    fixed: &[u8],
    force: Vec<f64>,
    name: String,
    equilibrate: bool,
    prescribed: &dyn Fn([V3; 3]) -> Option<V3>,
) -> Result<CaseResult, SetupError> {
    let problem = Problem {
        mesh: mesh.clone(),
        material: material.clone(),
        fixed: fixed.to_vec(),
        force,
    };
    // The equilibrated upper end reads each element's compliance tensor — isotropic
    // Gram or cubic Gram (V43) — so the cubic route certifies through the same law the
    // conforming solve used.
    let (u, rep) = solve(&problem, SolverOptions::default()).map_err(SetupError)?;
    let routed = problem.material.cubic.is_some();
    let (stress, stress_elem) = if routed {
        (
            nodal_stress_mat(mesh, &u, &problem.material),
            elem_stress_mat(mesh, &u, &problem.material),
        )
    } else {
        (
            nodal_stress(mesh, &u, &problem.material.young, problem.material.poisson),
            elem_stress(mesh, &u, &problem.material.young, problem.material.poisson),
        )
    };
    let vm_elem: Vec<f64> = stress_elem.iter().map(von_mises).collect();
    let sigma_min_elem: Vec<f64> = stress_elem.iter().map(min_compressive).collect();
    let vm: Vec<f64> = stress.iter().map(von_mises).collect();
    let max_d = (0..mesh.nodes.len())
        .map(|i| (u[3 * i].powi(2) + u[3 * i + 1].powi(2) + u[3 * i + 2].powi(2)).sqrt())
        .fold(0.0, f64::max);
    let compliance_upper = if equilibrate {
        Some(
            upper_compliance(&problem, prescribed)
                .map_err(SetupError)?
                .j,
        )
    } else {
        None
    };
    Ok(CaseResult {
        name,
        max_von_mises: vm.iter().cloned().fold(0.0, f64::max),
        max_vm_elem: vm_elem.iter().cloned().fold(0.0, f64::max),
        max_displacement: max_d,
        compliance: compliance(&problem.force, &u),
        compliance_upper,
        u,
        stress,
        von_mises: vm,
        sigma_min_elem,
        stress_elem,
        plastic_strain_elem: vec![0.0; mesh.tets.len()],
        grad_t_nodal: None,
        peel_nodal: Vec::new(),
        peel_elem: vec![0.0; mesh.tets.len()],
        max_layer_peel: 0.0,
        contact_pressure: Vec::new(),
        vm_elem,
        solve: rep,
        load_reports: Vec::new(),
        contact_reports: Vec::new(),
        material_summaries: Vec::new(),
        hertz_reports: Vec::new(),
        temperature: None,
        conduction: None,
    })
}

/// 3D Nonlinear Elasto-Plastic ($J_2$ Deformation / Ramberg–Osgood–Hollomon Secant-Modulus)
/// case solver: performs a linear Hookean trial solve first, and if any element exceeds
/// `yield_strength` ($\sigma_{\text{vM},e} > \sigma_y$), runs damped secant-modulus iterations
/// updating each yielded element's effective Young's modulus
/// $E_{\text{sec},e} = \sigma_{\text{flow}}(\varepsilon_{\text{eq},e}) / \varepsilon_{\text{eq},e}$
/// along the power-law hardening curve $\sigma_{\text{flow}} = \sigma_y (\varepsilon_{\text{eq}} / \varepsilon_y)^n$.
#[allow(clippy::too_many_arguments)]
pub fn run_case_elastoplastic(
    mesh: &P2Mesh,
    young: &[f64],
    poisson: f64,
    yield_strength: f64,
    yield_elem: &[f64],
    hardening_n: f64,
    fixed: &[u8],
    force: Vec<f64>,
    name: String,
    equilibrate: bool,
    prescribed: &dyn Fn([V3; 3]) -> Option<V3>,
) -> Result<CaseResult, SetupError> {
    run_case_elastoplastic_with_contacts(
        mesh,
        young,
        poisson,
        yield_strength,
        yield_elem,
        hardening_n,
        fixed,
        force,
        &[],
        name,
        equilibrate,
        prescribed,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn run_case_elastoplastic_with_contacts(
    mesh: &P2Mesh,
    young: &[f64],
    poisson: f64,
    yield_strength: f64,
    yield_elem: &[f64],
    hardening_n: f64,
    fixed: &[u8],
    force: Vec<f64>,
    contacts: &[ContactPatch],
    name: String,
    equilibrate: bool,
    prescribed: &dyn Fn([V3; 3]) -> Option<V3>,
) -> Result<CaseResult, SetupError> {
    let base_mat = Material::iso(young.to_vec(), poisson);
    let mut cur_case = run_case_with_contacts(
        mesh,
        &base_mat,
        fixed,
        force.clone(),
        contacts,
        name.clone(),
        equilibrate,
        prescribed,
    )?;
    let any_yielded = (0..mesh.tets.len()).any(|e| {
        let sy_e = yield_elem.get(e).copied().unwrap_or(yield_strength);
        sy_e > 0.0 && cur_case.vm_elem[e] > sy_e
    });
    if !any_yielded {
        return Ok(cur_case);
    }
    let n_hard = hardening_n.clamp(0.02, 0.60);
    let mut e_sec = young.to_vec();
    let mut plastic_strain_elem = vec![0.0f64; mesh.tets.len()];
    let mut total_iters = cur_case.solve.iterations;
    let n_passes = 3usize;
    for pass in 0..n_passes {
        let mut any_updated = false;
        for (e, &e0) in young.iter().enumerate() {
            let vm = cur_case.vm_elem[e];
            let sy_e = yield_elem.get(e).copied().unwrap_or(yield_strength);
            if sy_e > 0.0 && vm > sy_e && e0 > 0.0 {
                let eps_y = (sy_e / e0).max(1e-12);
                // Neuber energy-consistent local strain estimate from current secant state:
                // sigma * eps = vm^2 / e_sec => eps_eq / eps_y = (vm / sigma_y)^(2 / (n + 1))
                let over = (vm / sy_e).max(1.0);
                let eps_ratio =
                    ((e0 / e_sec[e].max(0.02 * e0)) * over.powf(2.0 / (n_hard + 1.0))).max(1.0);
                let eps_eq = eps_y * eps_ratio;
                let sigma_flow = sy_e * eps_ratio.powf(n_hard);
                let e_target = (sigma_flow / eps_eq).clamp(0.03 * e0, e0);
                e_sec[e] = 0.25 * e_sec[e] + 0.75 * e_target;
                plastic_strain_elem[e] = ((eps_eq - sigma_flow / e0).max(0.0)) * 100.0;
                any_updated = true;
            }
        }
        if !any_updated {
            break;
        }
        let sec_mat = Material::iso(e_sec.clone(), poisson);
        let next_case = run_case_with_contacts(
            mesh,
            &sec_mat,
            fixed,
            force.clone(),
            contacts,
            name.clone(),
            equilibrate && pass + 1 == n_passes,
            prescribed,
        )?;
        total_iters += next_case.solve.iterations;
        cur_case = next_case;
    }
    cur_case.plastic_strain_elem = plastic_strain_elem;
    cur_case.solve.iterations = total_iters;
    Ok(cur_case)
}

/// Recover 3D nodal temperature gradients `[∂T/∂x, ∂T/∂y, ∂T/∂z]` (`°C/mm`, `3 * nn` floats)
/// by evaluating the exact quadratic P2 basis gradient at each of the 10 nodes of every
/// tetrahedron and volume-averaging onto the mesh nodes.
pub fn compute_nodal_temperature_gradient(mesh: &P2Mesh, t: &[f64]) -> Vec<f64> {
    use fenics_element::{FiniteElement, P2Tetrahedron};
    let nn = mesh.nodes.len();
    let pts = P2Tetrahedron.nodal_coordinates();
    let ref_grads: Vec<Vec<[f64; 3]>> = pts
        .iter()
        .map(|xi| P2Tetrahedron.evaluate_gradients(xi))
        .collect();
    let mut acc = vec![0.0f64; 3 * nn];
    let mut w = vec![0.0f64; nn];
    for (e, tet) in mesh.tets.iter().enumerate() {
        let vol = mesh.tet_volume(e).abs();
        let map = fieldsmith_solve::assemble::element_map(mesh, e);
        for (a, g_ref) in ref_grads.iter().enumerate() {
            let mut gx = 0.0f64;
            let mut gy = 0.0f64;
            let mut gz = 0.0f64;
            for b in 0..10 {
                let gp = map.transform_gradient(&g_ref[b]);
                let tb = t[tet[b] as usize];
                gx += tb * gp[0];
                gy += tb * gp[1];
                gz += tb * gp[2];
            }
            let n = tet[a] as usize;
            acc[3 * n] += vol * gx;
            acc[3 * n + 1] += vol * gy;
            acc[3 * n + 2] += vol * gz;
            w[n] += vol;
        }
    }
    for n in 0..nn {
        let wn = w[n];
        if wn > 0.0 {
            acc[3 * n] /= wn;
            acc[3 * n + 1] /= wn;
            acc[3 * n + 2] /= wn;
        }
    }
    acc
}

/// Solve one thermal case: steady conduction from the case's temperature regions,
/// convection bands, and prescribed heat fluxes ([`solve_conduction`]), then the elastic
/// solve driven by the
/// thermal-expansion load from the document's reference temperature (`solve tref=`,
/// default 20 °C). Stress recovery carries the thermal term; the nodal temperature and
/// the conduction report travel on the result. A thermal case runs without mechanical
/// loads — mixed cases are named for later. Shared by the static path and the
/// verifier's resolved-model runs. `k` is one conductivity per element (all-ones = the
/// pinned unit solid); the graded path passes the fill's per-element map.
#[allow(clippy::too_many_arguments)]
pub fn run_thermal_case(
    doc: &Document,
    mesh: &P2Mesh,
    young: &[f64],
    poisson: f64,
    alpha: f64,
    fixed: &[u8],
    facets: &[Facet],
    name: String,
    h: f64,
    k: &[f64],
    equilibrate: bool,
) -> Result<CaseResult, SetupError> {
    let d = case_temperatures(doc, mesh, facets, &name, h)?;
    let (robin, spatial_robin) = case_convections_all(doc, mesh, facets, &name, h)?;
    let (flux, spatial_flux) = case_heat_fluxes_all(doc, mesh, facets, &name, h)?;
    let (t, creport) = solve_conduction_spatial(
        mesh,
        &d,
        k,
        &robin,
        &spatial_robin,
        &flux,
        &spatial_flux,
        SolverOptions::default(),
    )
    .map_err(SetupError)?;
    let grad_t = compute_nodal_temperature_gradient(mesh, &t);
    // ε_th = α·(T − t_ref): the reference temperature is the stress-free one.
    let t_ref = doc.solve.t_ref.unwrap_or(20.0);
    let dt: Vec<f64> = t.iter().map(|ti| ti - t_ref).collect();
    let force = thermal_load(mesh, &dt, young, poisson, alpha, &ThermalRefData::new());
    let problem = Problem {
        mesh: mesh.clone(),
        material: Material {
            young: young.to_vec(),
            poisson,
            cubic: None,
        },
        fixed: fixed.to_vec(),
        force,
    };
    let contacts = case_contact_patches(doc, mesh, facets, &name, h)?;
    let (u, rep, contact_pressure, contact_reports, compliance_upper) = if contacts.is_empty() {
        let (u, rep) = solve(&problem, SolverOptions::default()).map_err(SetupError)?;
        let cu = if equilibrate {
            Some(
                upper_compliance(&problem, &|_| Some([0.0, 0.0, 0.0]))
                    .map_err(SetupError)?
                    .j,
            )
        } else {
            None
        };
        (u, rep, Vec::new(), Vec::new(), cu)
    } else {
        let out = solve_unilateral_contact(
            mesh,
            &problem.material,
            fixed,
            &problem.force,
            &contacts,
            SolverOptions::default(),
        )
        .map_err(SetupError)?;
        (
            out.u,
            out.solve_report,
            out.nodal_pressure_mpa,
            out.reports,
            None,
        )
    };
    let stress = nodal_stress_thermal(mesh, &u, young, poisson, alpha, &dt);
    let stress_elem = elem_stress_thermal(mesh, &u, young, poisson, alpha, &dt);
    let vm: Vec<f64> = stress.iter().map(von_mises).collect();
    let vm_elem: Vec<f64> = stress_elem.iter().map(von_mises).collect();
    let sigma_min_elem: Vec<f64> = stress_elem.iter().map(min_compressive).collect();
    let max_d = (0..mesh.nodes.len())
        .map(|i| (u[3 * i].powi(2) + u[3 * i + 1].powi(2) + u[3 * i + 2].powi(2)).sqrt())
        .fold(0.0, f64::max);
    Ok(CaseResult {
        name,
        max_von_mises: vm.iter().cloned().fold(0.0, f64::max),
        max_vm_elem: vm_elem.iter().cloned().fold(0.0, f64::max),
        max_displacement: max_d,
        compliance: compliance(&problem.force, &u),
        compliance_upper,
        u,
        stress,
        von_mises: vm,
        sigma_min_elem,
        stress_elem,
        plastic_strain_elem: vec![0.0; mesh.tets.len()],
        grad_t_nodal: Some(grad_t),
        peel_nodal: Vec::new(),
        peel_elem: vec![0.0; mesh.tets.len()],
        max_layer_peel: 0.0,
        contact_pressure,
        vm_elem,
        solve: rep,
        load_reports: Vec::new(),
        contact_reports,
        material_summaries: Vec::new(),
        hertz_reports: Vec::new(),
        temperature: Some(t),
        conduction: Some(creport),
    })
}

/// Multi-material thermal case solve (`V53`): uses per-element thermal expansion
/// `alpha_elem[e]` alongside per-element `young[e]`. Bit-identical to [`run_thermal_case`]
/// when `alpha_elem` is uniform.
#[allow(clippy::too_many_arguments)]
pub fn run_thermal_case_multi(
    doc: &Document,
    mesh: &P2Mesh,
    young: &[f64],
    poisson: f64,
    alpha_elem: &[f64],
    fixed: &[u8],
    facets: &[Facet],
    name: String,
    h: f64,
    k: &[f64],
    equilibrate: bool,
) -> Result<CaseResult, SetupError> {
    run_thermal_case_multi_with_regions(
        doc,
        mesh,
        young,
        poisson,
        alpha_elem,
        fixed,
        facets,
        name,
        h,
        k,
        equilibrate,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_thermal_case_multi_with_regions(
    doc: &Document,
    mesh: &P2Mesh,
    young: &[f64],
    poisson: f64,
    alpha_elem: &[f64],
    fixed: &[u8],
    facets: &[Facet],
    name: String,
    h: f64,
    k: &[f64],
    equilibrate: bool,
    region_lookup: Option<&RegionLookup<'_>>,
) -> Result<CaseResult, SetupError> {
    let d = case_temperatures_with_regions(doc, mesh, facets, &name, h, region_lookup)?;
    let (robin, spatial_robin) =
        case_convections_all_with_regions(doc, mesh, facets, &name, h, region_lookup)?;
    let (flux, spatial_flux) =
        case_heat_fluxes_all_with_regions(doc, mesh, facets, &name, h, region_lookup)?;
    let (t, creport) = solve_conduction_spatial(
        mesh,
        &d,
        k,
        &robin,
        &spatial_robin,
        &flux,
        &spatial_flux,
        SolverOptions::default(),
    )
    .map_err(SetupError)?;
    let grad_t = compute_nodal_temperature_gradient(mesh, &t);
    let contacts = case_contact_patches_with_regions(doc, mesh, facets, &name, h, region_lookup)?;
    // Pure thermal conduction (no mechanical supports/contacts or zero CTE): return exact nodal
    // temperature field and conduction report without forcing an elastic stress solve.
    if (fixed.iter().all(|&m| m == 0) && contacts.is_empty())
        || alpha_elem.iter().all(|&a| a.abs() < 1e-18)
    {
        let nn = mesh.nodes.len();
        let ne = mesh.tets.len();
        return Ok(CaseResult {
            name,
            max_von_mises: 0.0,
            max_vm_elem: 0.0,
            max_displacement: 0.0,
            compliance: 0.0,
            compliance_upper: if equilibrate { Some(0.0) } else { None },
            u: vec![0.0; nn * 3],
            stress: vec![Stress::default(); nn],
            von_mises: vec![0.0; nn],
            sigma_min_elem: vec![0.0; ne],
            stress_elem: vec![Stress::default(); ne],
            plastic_strain_elem: vec![0.0; ne],
            grad_t_nodal: Some(grad_t),
            peel_nodal: Vec::new(),
            peel_elem: vec![0.0; ne],
            max_layer_peel: 0.0,
            contact_pressure: Vec::new(),
            vm_elem: vec![0.0; ne],
            solve: creport.clone(),
            load_reports: Vec::new(),
            contact_reports: Vec::new(),
            material_summaries: Vec::new(),
            hertz_reports: Vec::new(),
            temperature: Some(t),
            conduction: Some(creport),
        });
    }
    let t_ref = doc.solve.t_ref.unwrap_or(20.0);
    let dt: Vec<f64> = t.iter().map(|ti| ti - t_ref).collect();
    let force = thermal_load_multi(
        mesh,
        &dt,
        young,
        poisson,
        alpha_elem,
        &ThermalRefData::new(),
    );
    let problem = Problem {
        mesh: mesh.clone(),
        material: Material {
            young: young.to_vec(),
            poisson,
            cubic: None,
        },
        fixed: fixed.to_vec(),
        force,
    };
    let (u, rep, contact_pressure, contact_reports, compliance_upper) = if contacts.is_empty() {
        let (u, rep) = solve(&problem, SolverOptions::default()).map_err(SetupError)?;
        let cu = if equilibrate {
            Some(
                upper_compliance(&problem, &|_| Some([0.0, 0.0, 0.0]))
                    .map_err(SetupError)?
                    .j,
            )
        } else {
            None
        };
        (u, rep, Vec::new(), Vec::new(), cu)
    } else {
        let out = solve_unilateral_contact(
            mesh,
            &problem.material,
            fixed,
            &problem.force,
            &contacts,
            SolverOptions::default(),
        )
        .map_err(SetupError)?;
        (
            out.u,
            out.solve_report,
            out.nodal_pressure_mpa,
            out.reports,
            None,
        )
    };
    let stress = nodal_stress_thermal_multi(mesh, &u, young, poisson, alpha_elem, &dt);
    let stress_elem = elem_stress_thermal_multi(mesh, &u, young, poisson, alpha_elem, &dt);
    let vm: Vec<f64> = stress.iter().map(von_mises).collect();
    let vm_elem: Vec<f64> = stress_elem.iter().map(von_mises).collect();
    let sigma_min_elem: Vec<f64> = stress_elem.iter().map(min_compressive).collect();
    let max_d = (0..mesh.nodes.len())
        .map(|i| (u[3 * i].powi(2) + u[3 * i + 1].powi(2) + u[3 * i + 2].powi(2)).sqrt())
        .fold(0.0, f64::max);
    Ok(CaseResult {
        name,
        max_von_mises: vm.iter().cloned().fold(0.0, f64::max),
        max_vm_elem: vm_elem.iter().cloned().fold(0.0, f64::max),
        max_displacement: max_d,
        compliance: compliance(&problem.force, &u),
        compliance_upper,
        u,
        stress,
        von_mises: vm,
        sigma_min_elem,
        stress_elem,
        plastic_strain_elem: vec![0.0; mesh.tets.len()],
        grad_t_nodal: Some(grad_t),
        peel_nodal: Vec::new(),
        peel_elem: vec![0.0; mesh.tets.len()],
        max_layer_peel: 0.0,
        contact_pressure,
        vm_elem,
        solve: rep,
        load_reports: Vec::new(),
        contact_reports,
        material_summaries: Vec::new(),
        hertz_reports: Vec::new(),
        temperature: Some(t),
        conduction: Some(creport),
    })
}

/// Collect non-suppressed additive nodes carrying an explicit `material` label distinct
/// from `doc.material`, paired with their material id, world-frame compiled SDF expression,
/// and resolved [`materials::Material`].
pub(crate) fn collect_labelled_volumes(
    doc: &Document,
    nodes: &[fieldsmith_doc::Node],
    parent_xforms: &[expr::Rigid],
    out: &mut Vec<(String, expr::Expr, materials::Material)>,
) -> Result<(), SetupError> {
    for n in nodes {
        if n.suppressed {
            continue;
        }
        if n.op != fieldsmith_doc::Op::Subtract {
            if let Some(mid) = &n.material {
                if mid != &doc.material {
                    let m = materials::find(doc, mid).ok_or_else(|| {
                        SetupError(format!("unknown material '{mid}' on '{}'", n.id))
                    })?;
                    let mut e = expr::compile_node(doc, n);
                    for xf in parent_xforms.iter().rev() {
                        e = expr::Expr::Xform {
                            m: *xf,
                            e: Box::new(e),
                        };
                    }
                    out.push((mid.clone(), e, m));
                }
            }
            if let fieldsmith_doc::NodeKind::Group { children, .. } = &n.kind {
                let mut next = parent_xforms.to_vec();
                if !n.transform.is_identity() {
                    next.push(expr::Rigid::from_doc(&n.transform));
                }
                collect_labelled_volumes(doc, children, &next, out)?;
            }
        }
    }
    Ok(())
}

/// The meshing and constraint stage of the pipeline, shared by the static (`analyse_full`)
/// and modal (`analyse_modes`) paths: field → resolution size → voxel mesh → P2 mesh +
/// boundary facets → region maps → support mask. `need_loads` selects the static path's
/// "add a load" rule; the modal path needs supports only.
pub(crate) struct Prepared {
    pub(crate) mesh: P2Mesh,
    pub(crate) facets: Vec<Facet>,
    pub(crate) surface: Vec<[u32; 6]>,
    pub(crate) surface_owner: Vec<u32>,
    pub(crate) surface_region: Vec<u32>,
    pub(crate) region_facet_sets: Vec<Vec<u32>>,
    pub(crate) fixed: Vec<u8>,
    pub(crate) mat: materials::Material,
    pub(crate) mat_table: Vec<materials::Material>,
    pub(crate) mat_elem: Vec<u16>,
    pub(crate) young: Vec<f64>,
    pub(crate) yield_elem: Vec<f64>,
    pub(crate) k_elem: Vec<f64>,
    pub(crate) k_phys_elem: Vec<f64>,
    pub(crate) c_vol_elem: Vec<f64>,
    pub(crate) alpha_elem: Vec<Option<f64>>,
    pub(crate) rho_avg: f64,
    pub(crate) mass_g: f64,
    pub(crate) h: f64,
    pub(crate) quality: Quality,
    pub(crate) mesh_ms: f64,
}

fn is_display_overlay_id(id: &str) -> bool {
    id.starts_with("rf_3d_") || id.starts_with("lobe_") || id.starts_with("prop_disc_")
}

fn is_fluid_volume_node(
    doc: &Document,
    n: &fieldsmith_doc::Node,
    region_shapes: &std::collections::HashSet<&str>,
) -> bool {
    if n.suppressed || n.op == fieldsmith_doc::Op::Subtract || region_shapes.contains(n.id.as_str())
    {
        return false;
    }
    let Some(mid) = n.material.as_deref() else {
        return false;
    };
    materials::find(doc, mid).is_some_and(|m| !m.role.is_structural())
}

fn collect_region_shapes(doc: &Document) -> std::collections::HashSet<&str> {
    let mut set = std::collections::HashSet::new();
    for r in &doc.regions {
        for item in &r.selectors {
            set.insert(item.shape.as_str());
        }
    }
    set
}

fn has_any_structural_additive_node(
    doc: &Document,
    nodes: &[fieldsmith_doc::Node],
    region_shapes: &std::collections::HashSet<&str>,
) -> bool {
    for n in nodes {
        if n.suppressed || n.op == fieldsmith_doc::Op::Subtract || is_display_overlay_id(&n.id) {
            continue;
        }
        if let fieldsmith_doc::NodeKind::Group { children, .. } = &n.kind {
            if has_any_structural_additive_node(doc, children, region_shapes) {
                return true;
            }
        } else if !is_fluid_volume_node(doc, n, region_shapes) {
            return true;
        }
    }
    false
}

fn has_non_structural_overlays(
    doc: &Document,
    nodes: &[fieldsmith_doc::Node],
    region_shapes: &std::collections::HashSet<&str>,
    suppress_fluids: bool,
) -> bool {
    for n in nodes {
        if !n.suppressed
            && (is_display_overlay_id(&n.id)
                || (suppress_fluids && is_fluid_volume_node(doc, n, region_shapes)))
        {
            return true;
        }
        if let fieldsmith_doc::NodeKind::Group { children, .. } = &n.kind {
            if has_non_structural_overlays(doc, children, region_shapes, suppress_fluids) {
                return true;
            }
        }
    }
    false
}

fn suppress_non_structural_overlays(
    doc_ref: &Document,
    nodes: &mut [fieldsmith_doc::Node],
    region_shapes: &std::collections::HashSet<&str>,
    suppress_fluids: bool,
) {
    for n in nodes {
        if is_display_overlay_id(&n.id)
            || (suppress_fluids && is_fluid_volume_node(doc_ref, n, region_shapes))
        {
            n.suppressed = true;
            continue;
        }
        if let fieldsmith_doc::NodeKind::Group { children, .. } = &mut n.kind {
            suppress_non_structural_overlays(doc_ref, children, region_shapes, suppress_fluids);
        }
    }
}

pub fn structural_doc(doc: &Document) -> std::borrow::Cow<'_, Document> {
    let region_shapes = collect_region_shapes(doc);
    let suppress_fluids = has_any_structural_additive_node(doc, &doc.root, &region_shapes);
    if !has_non_structural_overlays(doc, &doc.root, &region_shapes, suppress_fluids) {
        return std::borrow::Cow::Borrowed(doc);
    }
    let mut cloned = doc.clone();
    suppress_non_structural_overlays(doc, &mut cloned.root, &region_shapes, suppress_fluids);
    std::borrow::Cow::Owned(cloned)
}

pub(crate) fn prepare(
    doc: &Document,
    res: Resolution,
    clock: Clock,
    need_loads: bool,
) -> Result<Prepared, SetupError> {
    let sdoc = structural_doc(doc);
    let doc = sdoc.as_ref();
    let t0 = clock();
    let body = expr::compile_body(doc);
    let b = expr::bounds(&body);
    if b.is_empty() {
        return Err(SetupError("the model is empty".into()));
    }
    let has_thermal =
        !doc.temperatures.is_empty() || !doc.convections.is_empty() || !doc.heat_fluxes.is_empty();
    if doc.supports.is_empty() && doc.contacts.is_empty() && (!has_thermal || !doc.loads.is_empty())
    {
        return Err(SetupError(
            "add a support: the part needs something to hold it".into(),
        ));
    }
    if need_loads && doc.loads.is_empty() && !has_thermal {
        return Err(SetupError("add a load".into()));
    }
    let mat = material_of(doc)?;
    let vol_mm3 = fieldsmith_field::volume::integrate(
        &body,
        fieldsmith_field::volume::default_spacing(&b) * 2.0,
        None,
    );
    let h = match res {
        Resolution::Size(h) => h,
        Resolution::Dofs(n) => size_for_dofs(vol_mm3.max(1e-9), n),
    };
    let f = |p: [f64; 3]| expr::eval(&body, p).v;
    let (mut lin, _) = stuff(f, b.lo, b.hi, h);
    lin.compact();
    if lin.tets.is_empty() {
        return Err(SetupError(
            "the part is too thin to mesh at this resolution".into(),
        ));
    }
    let quality = fieldsmith_mesh::quality(&lin);
    let mesh = P2Mesh::from_linear(&lin.verts, &lin.tets);
    let boundary: Vec<([u32; 3], u32)> = lin.boundary();
    let t_mesh = clock();

    // Boundary faces as P2 triangles (and which tet owns them). Keep mid-edge nodes at exact
    // affine chord midpoints `0.5 * (pa + pb)` so the constant-Jacobian `P2Tetrahedron`
    // assembly satisfies the linear thermo-elastic patch test (`V20`) to machine precision.
    let facets: Vec<Facet> = boundary
        .iter()
        .map(|(f, t)| {
            let tet = &mesh.tets[*t as usize];
            let local = f.map(|v| {
                tet[..4]
                    .iter()
                    .position(|&x| x == v)
                    .expect("face vertex in tet")
            });
            Facet {
                nodes: fieldsmith_solve::p2::face_nodes(tet, local),
            }
        })
        .collect();
    let surface: Vec<[u32; 6]> = facets.iter().map(|f| f.nodes).collect();
    let surface_owner: Vec<u32> = boundary.iter().map(|(_, t)| *t).collect();
    let mut surface_region = vec![u32::MAX; surface.len()];
    let mut region_facet_sets: Vec<Vec<u32>> = vec![Vec::new(); doc.regions.len()];
    for (ri, r) in doc.regions.iter().enumerate() {
        if let Ok(fs) = region_facets(doc, &r.id, &mesh, &facets, h) {
            region_facet_sets[ri] = fs.iter().map(|&i| i as u32).collect();
            for fi in fs {
                surface_region[fi] = ri as u32;
            }
        }
    }

    // Supports and per-volume material assignments (V53).
    let fixed = fixed_mask(doc, &mesh, &facets, h)?;
    let mut labelled = Vec::new();
    collect_labelled_volumes(doc, &doc.root, &[], &mut labelled)?;
    let mut mat_table = vec![mat.clone()];
    let mut mat_elem = vec![0u16; mesh.tets.len()];
    let mut young = vec![mat.e; mesh.tets.len()];
    let mut yield_elem = vec![mat.yield_strength; mesh.tets.len()];
    let mut k_elem = vec![1.0; mesh.tets.len()];
    let mut k_phys_elem = vec![mat.effective_k_w_mm_k(); mesh.tets.len()];
    let mut c_vol_elem = vec![mat.volumetric_heat_capacity_j_mm3_k(); mesh.tets.len()];
    let mut alpha_elem = vec![mat.alpha; mesh.tets.len()];
    let mut rho_avg = mat.density;
    let mut mass_g = vol_mm3 * mat.density / 1000.0;
    if !labelled.is_empty() {
        let base_k = mat.k.unwrap_or(1.0).max(1e-9);
        let mut weighted_rho = 0.0f64;
        let mut total_tet_vol = 0.0f64;
        for (e, tet) in mesh.tets.iter().enumerate() {
            let v0 = mesh.nodes[tet[0] as usize];
            let v1 = mesh.nodes[tet[1] as usize];
            let v2 = mesh.nodes[tet[2] as usize];
            let v3 = mesh.nodes[tet[3] as usize];
            let c = [
                0.25 * (v0[0] + v1[0] + v2[0] + v3[0]),
                0.25 * (v0[1] + v1[1] + v2[1] + v3[1]),
                0.25 * (v0[2] + v1[2] + v2[2] + v3[2]),
            ];
            let mut m_e = &mat;
            let mut m_idx = 0u16;
            for (_, vexpr, vmat) in &labelled {
                if expr::eval(vexpr, c).v <= 1e-6 * h {
                    m_e = vmat;
                    m_idx = if let Some(pos) = mat_table.iter().position(|x| x.id == vmat.id) {
                        pos as u16
                    } else {
                        let pos = mat_table.len() as u16;
                        mat_table.push(vmat.clone());
                        pos
                    };
                }
            }
            mat_elem[e] = m_idx;
            young[e] = m_e.e;
            yield_elem[e] = m_e.yield_strength;
            k_elem[e] = m_e.k.unwrap_or(base_k) / base_k;
            k_phys_elem[e] = m_e.effective_k_w_mm_k();
            c_vol_elem[e] = m_e.volumetric_heat_capacity_j_mm3_k();
            alpha_elem[e] = m_e.alpha;
            let tv = mesh.tet_volume(e).abs();
            weighted_rho += tv * m_e.density;
            total_tet_vol += tv;
        }
        if total_tet_vol > 0.0 {
            rho_avg = weighted_rho / total_tet_vol;
            mass_g = vol_mm3 * rho_avg / 1000.0;
        }
    }
    Ok(Prepared {
        mesh,
        facets,
        surface,
        surface_owner,
        surface_region,
        region_facet_sets,
        fixed,
        mat,
        mat_table,
        mat_elem,
        young,
        yield_elem,
        k_elem,
        k_phys_elem,
        c_vol_elem,
        alpha_elem,
        rho_avg,
        mass_g,
        h,
        quality,
        mesh_ms: t_mesh - t0,
    })
}

/// Modal analysis (M8): the same meshing, material and region-based supports as `analyse`,
/// without loads — mode frequencies need the part held, not pushed. Solves the first
/// `count` modes on the document resolution's mesh. Modal-only callers (CLI `--modes`,
/// V13) get this; `analyse_full(…, Some(count))` appends the same run to the static
/// analysis on the shared mesh.
#[derive(Clone, Debug, Serialize)]
pub struct ModalRun {
    /// The mesh's provenance (elements, DOFs, quality, mesh time). `iterations` stays 0:
    /// the eigen route reports no iteration counts.
    pub provenance: Provenance,
    pub modal: fieldsmith_solve::modal::ModalResult,
}

pub fn analyse_modes(
    doc: &Document,
    res: Resolution,
    clock: Clock,
    count: usize,
) -> Result<ModalRun, SetupError> {
    let sys_resolved = crate::declarative_system::resolve_system_doc(doc)?;
    let doc = sys_resolved.as_ref();
    let Prepared {
        mesh,
        fixed,
        mat,
        young,
        rho_avg,
        h,
        quality,
        mesh_ms,
        ..
    } = prepare(doc, res, clock, false)?;
    // Density g/cm³ → N·s²/mm⁴ (the modal solve's units, mm-N-s).
    let t_modal = clock();
    let mut modal = fieldsmith_solve::solve_modes(
        &mesh,
        &young,
        mat.nu,
        rho_avg * 1e-9,
        &fixed,
        &fieldsmith_solve::ModeOptions {
            count,
            ..Default::default()
        },
    )
    .map_err(SetupError)?;
    // The solver runs clock-free (std clocks panic on wasm32); the caller times it.
    modal.solve_ms = clock() - t_modal;
    Ok(ModalRun {
        provenance: Provenance {
            elements: mesh.tets.len(),
            order: 2,
            nodes: mesh.nodes.len(),
            dofs: mesh.nodes.len() * 3,
            element_size: h,
            mesh_ms,
            solve_ms: modal.solve_ms,
            thermal_ms: 0.0,
            total_ms: mesh_ms + modal.solve_ms,
            quality,
            iterations: 0,
        },
        modal,
    })
}

/// The recovery's boundary-classification closure from the fixed mask and the load
/// builder's prescribed per-facet tractions: a loaded facet keeps its constant traction,
/// a supported side's reaction is free, every other boundary facet is traction-free.
/// Node positions key by exact f64 bits (the nodes are the solve's mesh).
pub(crate) fn prescribed_fn<'a>(
    node_key: &'a std::collections::HashMap<[u64; 3], u8>,
    loaded: &'a std::collections::HashMap<[u64; 9], V3>,
) -> impl Fn([V3; 3]) -> Option<V3> + 'a {
    move |ps: [V3; 3]| {
        let mut key: Vec<u64> = ps.iter().flat_map(|p| p.map(|c| c.to_bits())).collect();
        key.sort_unstable();
        let mut key2 = [0u64; 9];
        key2.copy_from_slice(&key);
        match loaded.get(&key2) {
            Some(t) => Some(*t),
            None => {
                // No prescribed traction: a facet on a supported side is Dirichlet
                // (its reaction is free), every other boundary facet is traction-free.
                let pinned = ps.iter().any(|p| {
                    node_key
                        .get(&[p[0].to_bits(), p[1].to_bits(), p[2].to_bits()])
                        .is_some_and(|&m| m != 0)
                });
                if pinned {
                    None
                } else {
                    Some([0.0, 0.0, 0.0])
                }
            }
        }
    }
}

/// Full analysis: static cases, plus — when `modes` is set — the first mode frequencies
/// solved on the same mesh (one meshing serves both). `analyse` is the static-only case.
pub fn analyse_full(
    doc: &Document,
    res: Resolution,
    clock: Clock,
    modes: Option<usize>,
    equilibrate: bool,
) -> Result<Analysis, SetupError> {
    // Geometry-free machine sheet: a `machine` block with no part geometry solves the machine twin
    // directly (analytical, no FEM mesh). Part+machine documents fall through to the FEM solve and
    // attach the machine result below.
    if let Some(mspec) = &doc.machine_block {
        if doc.root.is_empty() {
            let result = crate::machine_bridge::solve_machine(mspec).map_err(SetupError)?;
            return Ok(machine_only_analysis(result));
        }
    }
    let machine_spec = doc.machine_block.clone();
    let coupled_doc = crate::declarative_system::resolve_coupled_doc(doc)?;
    let (sys_resolved, system_visual) =
        crate::declarative_system::resolve_system_doc_and_visual(&coupled_doc)?;
    let sdoc = structural_doc(sys_resolved.as_ref());
    let mut channel_seeded_doc: Option<Document> = None;
    if sdoc.channel.is_some() {
        let mut seeded = sdoc.as_ref().clone();
        crate::channel::seed_channel_bcs_for_prepare(&mut seeded)?;
        channel_seeded_doc = Some(seeded);
    }
    let prep_doc = channel_seeded_doc.as_ref().unwrap_or(sdoc.as_ref());
    let Prepared {
        mesh,
        facets,
        surface,
        surface_owner,
        surface_region,
        region_facet_sets,
        fixed,
        mat,
        mat_table,
        mat_elem,
        young,
        yield_elem,
        k_elem,
        k_phys_elem,
        c_vol_elem,
        alpha_elem,
        rho_avg,
        mass_g,
        h,
        quality,
        mesh_ms,
    } = prepare(prep_doc, res, clock, modes.is_none())?;
    let channel_result = if let Some(ref mut ch_doc) = channel_seeded_doc {
        Some(crate::channel::resolve_channel_coupling_on_prepared(
            ch_doc,
            &mesh,
            &facets,
            &fixed,
            &mat,
            &young,
            &k_elem,
            &alpha_elem,
            h,
        )?)
    } else {
        None
    };
    let doc = channel_seeded_doc.as_ref().unwrap_or(sdoc.as_ref());
    // `prepare` has just returned, so `clock` is its meshing end; its t0 is mesh_ms back.
    let t_mesh = clock();
    let t0 = t_mesh - mesh_ms;
    let nn = mesh.nodes.len();
    let mut cases = Vec::new();
    let mut iterations = 0;
    let nl_plastic = doc.solve.plasticity == Some(fieldsmith_doc::PlasticityLaw::J2);
    let hardening_n = doc.solve.hardening_n.or(mat.hardening_n).unwrap_or(0.18);
    for name in case_names(doc) {
        let (force, reports, prescribed_map) = case_force_report(doc, &mesh, &facets, &name, h)?;
        let contacts = case_contact_patches(doc, &mesh, &facets, &name, h)?;
        let mut node_key: std::collections::HashMap<[u64; 3], u8> =
            std::collections::HashMap::new();
        for (i, p) in mesh.nodes.iter().enumerate() {
            node_key.insert([p[0].to_bits(), p[1].to_bits(), p[2].to_bits()], fixed[i]);
        }
        let prescribed = prescribed_fn(&node_key, &prescribed_map);
        let mut case =
            if nl_plastic && (mat.yield_strength > 0.0 || yield_elem.iter().any(|&y| y > 0.0)) {
                run_case_elastoplastic_with_contacts(
                    &mesh,
                    &young,
                    mat.nu,
                    mat.yield_strength,
                    &yield_elem,
                    hardening_n,
                    &fixed,
                    force,
                    &contacts,
                    name,
                    equilibrate,
                    &prescribed,
                )?
            } else {
                run_case_with_contacts(
                    &mesh,
                    &Material::iso(young.to_vec(), mat.nu),
                    &fixed,
                    force,
                    &contacts,
                    name,
                    equilibrate,
                    &prescribed,
                )?
            };
        case.load_reports = reports;
        iterations += case.solve.iterations;
        cases.push(case);
    }
    let t_static_end = clock();
    // Thermal cases (M14): per case a conduction solve then the expansion solve, on the
    // same mesh and supports. Their results run beside the mechanical ones.
    let mut thermal_ms = 0.0;
    let mut transient = Vec::new();
    let thermal_cases = doc.thermal_cases();
    if !thermal_cases.is_empty() {
        let has_supports = fixed.iter().any(|&m| m != 0) || !doc.contacts.is_empty();
        let mut alphas = Vec::with_capacity(alpha_elem.len());
        if has_supports {
            let _ = mat.alpha.ok_or_else(|| {
                SetupError(format!(
                    "The thermal flow needs a thermal-expansion coefficient and material '{}' \
                     states none — pick a material whose sheet states a CTE, or give a custom \
                     material an a= value",
                    doc.material
                ))
            })?;
            for &a in &alpha_elem {
                let av = a.ok_or_else(|| {
                    SetupError(
                        "The thermal flow needs a thermal-expansion coefficient on every assigned \
                         volume material — pick a material whose sheet states a CTE, or give a custom \
                         material an a= value"
                            .into(),
                    )
                })?;
                alphas.push(av);
            }
        } else {
            alphas.resize(alpha_elem.len(), 0.0);
        }
        let t_thermal = clock();
        if let Some(t_end) = doc.solve.t_end {
            let steps = doc
                .solve
                .steps
                .unwrap_or(transient::DEFAULT_TRANSIENT_STEPS);
            let t_init = doc.solve.t_init.or(doc.solve.t_ref).unwrap_or(20.0);
            let diffusivity_mm2_s =
                mat.effective_k_w_mm_k() / mat.volumetric_heat_capacity_j_mm3_k().max(1e-18);
            for name in thermal_cases {
                let (case, tr_rep) = transient::run_transient_thermal_case_multi_with_regions(
                    doc,
                    &mesh,
                    &young,
                    mat.nu,
                    &alphas,
                    &fixed,
                    &facets,
                    name,
                    h,
                    &k_phys_elem,
                    &c_vol_elem,
                    diffusivity_mm2_s,
                    t_init,
                    t_end,
                    steps,
                    None,
                )?;
                iterations += case.solve.iterations;
                cases.push(case);
                transient.push(tr_rep);
            }
        } else {
            for name in thermal_cases {
                // Thermal cases prescribe no boundary traction; the expansion pseudo-load is
                // the body, the supports' reaction tractions are free.
                let case = run_thermal_case_multi(
                    doc,
                    &mesh,
                    &young,
                    mat.nu,
                    &alphas,
                    &fixed,
                    &facets,
                    name,
                    h,
                    &k_elem,
                    equilibrate,
                )?;
                iterations += case.solve.iterations;
                cases.push(case);
            }
        }
        thermal_ms = clock() - t_thermal;
    }
    if cases.is_empty() && modes.is_some() {
        let ne = mesh.tets.len();
        cases.push(CaseResult {
            name: "Modal".into(),
            u: vec![0.0; nn * 3],
            stress: vec![Stress::default(); nn],
            von_mises: vec![0.0; nn],
            vm_elem: vec![0.0; ne],
            sigma_min_elem: vec![0.0; ne],
            stress_elem: vec![Stress::default(); ne],
            plastic_strain_elem: vec![0.0; ne],
            grad_t_nodal: None,
            peel_nodal: Vec::new(),
            peel_elem: vec![0.0; ne],
            max_layer_peel: 0.0,
            contact_pressure: Vec::new(),
            max_von_mises: 0.0,
            max_vm_elem: 0.0,
            max_displacement: 0.0,
            compliance: 0.0,
            compliance_upper: None,
            solve: SolveReport {
                dofs: nn * 3,
                free_dofs: nn * 3,
                coarse_dofs: 0,
                iterations: 0,
                rel_residual: 0.0,
                converged: true,
                ..Default::default()
            },
            load_reports: Vec::new(),
            contact_reports: Vec::new(),
            material_summaries: Vec::new(),
            hertz_reports: Vec::new(),
            temperature: None,
            conduction: None,
        });
    }
    // Inter-layer peel utilization across all cases for the document's build orientation
    // (`solve build=(theta, phi)`, default `+Z`), plus a hemisphere orientation sweep.
    let (yield_z, shear_z) = mat.effective_layer_strengths();
    let build_angles = doc.solve.build.unwrap_or([0.0, 0.0]);
    let b_hat = crate::overhang::build_axis_from_angles(build_angles[0], build_angles[1]);
    for c in &mut cases {
        populate_case_peel(c, b_hat, yield_z, shear_z);
        if mat_table.len() > 1 {
            c.material_summaries =
                compute_material_summaries(&mesh, &mat_table, &mat_elem, &c.u, &c.vm_elem);
        }
        if !doc.hertz_contacts.is_empty() && (c.temperature.is_none() || doc.loads.is_empty()) {
            c.hertz_reports = evaluate_hertz_contacts(doc, &c.name)?;
        }
    }
    let (best_build_angles, min_peak_peel, worst_build_angles, max_peak_peel) =
        sweep_build_orientations(&cases, yield_z, shear_z, None);
    let body_expr = expr::compile_body(doc);
    let overhang = crate::overhang::evaluate_p2_surface_overhang(
        &mesh.nodes,
        &surface,
        &body_expr,
        b_hat,
        crate::overhang::DEFAULT_OVERHANG_DEG,
    );

    // Envelope over every case — mechanical and thermal: the tracked readout is the
    // worst stress the part can see from any of them.
    let envelope = (0..nn)
        .map(|i| cases.iter().map(|c| c.von_mises[i]).fold(0.0, f64::max))
        .collect();
    let envelope_elem = (0..mesh.tets.len())
        .map(|e| cases.iter().map(|c| c.vm_elem[e]).fold(0.0, f64::max))
        .collect();
    let peel_envelope_elem = (0..mesh.tets.len())
        .map(|e| cases.iter().map(|c| c.peel_elem[e]).fold(0.0, f64::max))
        .collect();
    // Density g/cm³ → N·s²/mm⁴ (the modal solve's units, mm-N-s).
    let modal = match modes {
        None => None,
        Some(count) => {
            // The solver runs clock-free (std clocks panic on wasm32); the caller times it.
            let t_modal = clock();
            let mut m = fieldsmith_solve::solve_modes(
                &mesh,
                &young,
                mat.nu,
                rho_avg * 1e-9,
                &fixed,
                &fieldsmith_solve::ModeOptions {
                    count,
                    ..Default::default()
                },
            )
            .map_err(SetupError)?;
            m.solve_ms = clock() - t_modal;
            Some(m)
        }
    };
    let provenance = Provenance {
        elements: mesh.tets.len(),
        order: 2,
        nodes: nn,
        dofs: nn * 3,
        element_size: h,
        mesh_ms,
        solve_ms: t_static_end - t_mesh,
        thermal_ms,
        total_ms: t_static_end - t0 + thermal_ms,
        quality,
        iterations,
    };
    Ok(Analysis {
        mesh,
        fixed,
        young,
        poisson: mat.nu,
        mass_g,
        yield_strength: mat.yield_strength,
        yield_z,
        shear_z,
        build_angles,
        best_build_angles,
        min_peak_peel,
        worst_build_angles,
        max_peak_peel,
        overhang,
        cases,
        envelope,
        envelope_elem,
        peel_envelope_elem,
        surface,
        surface_owner,
        surface_region,
        region_facet_sets,
        provenance,
        modes: modal,
        transient,
        system: system_visual,
        machine: machine_spec
            .as_ref()
            .and_then(|s| crate::machine_bridge::solve_machine(s).ok()),
        channel: channel_result,
    })
}

/// A minimal `Analysis` carrying only a machine-twin result (geometry-free `machine` sheet): empty
/// FEM mesh/cases, the analytical machine result attached. Lets `.fsm machine` documents solve in
/// both the CLI and the browser without part geometry.
fn machine_only_analysis(result: fieldsmith_solve::machine::CompensationResult) -> Analysis {
    Analysis {
        mesh: P2Mesh::default(),
        fixed: Vec::new(),
        young: Vec::new(),
        poisson: 0.0,
        mass_g: 0.0,
        yield_strength: 0.0,
        yield_z: 0.0,
        shear_z: 0.0,
        build_angles: [0.0, 0.0],
        best_build_angles: [0.0, 0.0],
        min_peak_peel: 0.0,
        worst_build_angles: [0.0, 0.0],
        max_peak_peel: 0.0,
        overhang: crate::overhang::OverhangReport {
            build_axis: [0.0, 0.0, 1.0],
            threshold_deg: 45.0,
            total_area_mm2: 0.0,
            overhang_area_mm2: 0.0,
            overhang_fraction: 0.0,
            max_overhang_deg: 0.0,
            overhang_tris: 0,
        },
        cases: Vec::new(),
        envelope: Vec::new(),
        envelope_elem: Vec::new(),
        peel_envelope_elem: Vec::new(),
        surface: Vec::new(),
        surface_owner: Vec::new(),
        surface_region: Vec::new(),
        region_facet_sets: Vec::new(),
        provenance: Provenance {
            elements: 0,
            order: 2,
            nodes: 0,
            dofs: 0,
            element_size: 0.0,
            mesh_ms: 0.0,
            solve_ms: 0.0,
            thermal_ms: 0.0,
            total_ms: 0.0,
            quality: Default::default(),
            iterations: 0,
        },
        modes: None,
        transient: Vec::new(),
        system: None,
        machine: Some(result),
        channel: None,
    }
}

/// The document-driven entry: static cases, plus the first `doc.solve.modes` mode
/// frequencies when the document asks for a modal run. (Explicit callers use
/// [`analyse_full`].)
pub fn analyse(doc: &Document, res: Resolution, clock: Clock) -> Result<Analysis, SetupError> {
    analyse_full(doc, res, clock, doc.solve.modes, false)
}

/// The compiled body field (for callers that need to evaluate it alongside an analysis).
pub fn body(doc: &Document) -> Expr {
    expr::compile_body(doc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fieldsmith_doc::fsm;

    fn parse(src: &str) -> Document {
        fsm::parse(&format!("fieldsmith 1\n{src}")).expect("valid test document")
    }

    fn now() -> f64 {
        use std::time::Instant;
        thread_local!(static T0: Instant = Instant::now());
        T0.with(|t| t.elapsed().as_secs_f64() * 1000.0)
    }

    /// Two regions claiming the same face: the shared map keeps the last claim, while each
    /// region's own facet set keeps the facets it actually matched.
    const OVERLAP: &str = "\
name \"Region overlap\"
custommaterial steel200 e=200000 nu=0.3 yield=250 density=7.85
material steel200
box bar size=(40, 10, 10) at=(20, 5, 5)
region one = bar.px
region two = bar.px
support clamp one fixed=xyz
load pull two force=(100, 0, 0)
";

    #[test]
    fn region_overlap_keeps_per_region_facet_sets() {
        let d = parse(OVERLAP);
        let a = analyse(&d, Resolution::Size(1.5), now).expect("analyse");
        let one = &a.region_facet_sets[0];
        let two = &a.region_facet_sets[1];
        assert!(!one.is_empty(), "region 'one' matched no facets");
        assert_eq!(one, two, "both regions claim the same face");

        // The shared map's last claim wins, and every claimed surface facet is exactly one of
        // the two sets.
        for (fi, &ri) in a.surface_region.iter().enumerate() {
            assert!(
                ri == 0 || ri == 1 || ri == u32::MAX,
                "facet {fi} mapped to region {ri}"
            );
            if ri != u32::MAX {
                assert!(
                    a.region_facet_sets[ri as usize].contains(&(fi as u32)),
                    "facet {fi} maps to region {ri} but its set lacks it"
                );
            }
        }
    }

    /// A mechanical case's compliance readout (the solver-side bound): fᵀu of the load
    /// vector the solve actually saw — here the 10 N pull. The pipelined mesh's surface
    /// nodes carry distance-field noise, so the native assert stakes a band around the
    /// exact c²·V/E; exactness is pinned to solver precision in fieldsmith-solve's
    /// bounds tests.
    const PULL: &str = "\
name \"Pulled bar\"
material petg
box beam size=(40, 10, 10) at=(20, 5, 5)
region pin = beam.nx
region rest = beam.ny
region base = beam.nz
region pull = beam.px
support pin_x pin fixed=x
support rest_y rest fixed=y
support base_z base fixed=z
load pull pull force=(10, 0, 0)
";

    #[test]
    fn case_compliance_is_the_bound_on_the_raw_load() {
        let d = parse(PULL);
        let young = materials::find(&d, "petg").expect("petg").e;
        // c = F/A = 10 N over the 100 mm² px face = 0.1 MPa; the uniform-tension
        // compliance is c²·V/E = F²·L/(E·A).
        let want = 10.0 * 10.0 * 40.0 / (young * 100.0);
        let a = analyse(&d, Resolution::Size(2.0), now).expect("analyse");
        let case = a
            .cases
            .iter()
            .find(|c| c.name == "Load 1")
            .expect("load case");
        assert!(case.solve.converged, "the bound presumes a converged solve");
        // The load the solve saw: 10 N on x (the provenance report's own resultant).
        assert!(
            (case.load_reports[0].resultant[0] - 10.0).abs() < 1e-9,
            "resultant {:?}",
            case.load_reports[0].resultant
        );
        assert!(case.compliance > 0.0, "compliance is not positive");
        // Without the equilibration the upper end is absent from the case and the wire.
        assert!(case.compliance_upper.is_none(), "absent by default");

        assert!(
            (case.compliance - want).abs() < 0.02 * want,
            "compliance {} vs c²·V/E {}",
            case.compliance,
            want
        );
        // Peak pull-direction displacement ≈ c·L/E, through the same surface noise.
        let ux = (0..a.mesh.nodes.len())
            .map(|i| case.u[3 * i])
            .fold(0.0f64, f64::max);
        let want_ux = 10.0 * 40.0 / (100.0 * young);
        println!(
            "  PULL: E = {young}, c²·V/E = {want:.8}, compliance = {:.8}, peak u_x = {ux:.4e} vs c·L/E = {want_ux:.4e}",
            case.compliance
        );
        assert!(
            (ux - want_ux).abs() < 0.02 * want_ux,
            "peak u_x {ux} vs c·L/E {want_ux}"
        );
    }

    /// The case-level upper bound: with `equilibrate` set, `analyse_full` recovers the
    /// statically admissible stress field per case and carries C(σ*) ≥ the interpolated
    /// truth (certified up to the P2 interpolation defect). The pulled bar's exact
    /// solution is in the span, so the recovered bound is tight: C(σ*) ≥ compliance −
    /// solver slop, both at the closed form c²·V/E.
    #[test]
    fn case_compliance_upper_recovers_the_certified_bracket() {
        let d = parse(PULL);
        let young = materials::find(&d, "petg").expect("petg").e;
        let want = 10.0 * 10.0 * 40.0 / (young * 100.0);
        // The production-size path: the sparse iterative recovery carries the flag far
        // beyond the dense budget, so the analysis-lens mesh gets a real bracket.
        let t_rec = std::time::Instant::now();
        let a = analyse_full(&d, Resolution::Size(2.0), now, None, true).expect("analyse");
        eprintln!("EQUILIBRATION WALL (ms): {}", t_rec.elapsed().as_millis());
        let case = a
            .cases
            .iter()
            .find(|c| c.name == "Load 1")
            .expect("load case");
        assert!(case.solve.converged);
        let up = case.compliance_upper.expect("the flag was set");
        // In-span: both ends at the closed form; the recovery's witness set held or the
        // recovery would have refused the whole analysis.
        assert!(
            (case.compliance - want).abs() < 0.02 * want,
            "lower end want={want}"
        );
        assert!(
            (up - want).abs() < 0.02 * want,
            "upper end: {up} vs want {want}"
        );
        // The certified ordering holds up to the witness slack the direct solve carries
        // (measured 1.0e-6 relative in-span): an engineering certificate, not a
        // floating-point identity.
        assert!(
            up >= case.compliance - 1e-4 * want,
            "bracket ordering: upper {up} vs lower {} (want {want})",
            case.compliance
        );
    }

    /// Modal on an unloaded cantilever (M8): supports alone define the constraints, so a
    /// document without loads still produces frequencies, ascending.
    const FREE: &str = "\
name \"Modal bar\"
custommaterial steel e=200000 nu=0.3 yield=250 density=7.85
material steel
box bar size=(40, 10, 10) at=(20, 5, 5)
region root = bar.px
support clamp root fixed=xyz
";

    #[test]
    fn modal_runs_without_loads_and_frequencies_ascend() {
        let d = parse(FREE);
        let run = analyse_modes(&d, Resolution::Size(1.5), now, 4).expect("modal run");
        let fs = &run.modal.frequencies;
        assert_eq!(fs.len(), 4);
        assert!(fs.iter().all(|f| *f > 0.0 && f.is_finite()));
        assert!(
            fs.windows(2).all(|w| w[0] <= w[1]),
            "frequencies descending: {fs:?}"
        );
        // Every mode carries a shape, and the shapes differ (M-ordering is not degenerate
        // here: a repeated frequency would come back as two distinct vectors anyway).
        let shapes = &run.modal.shapes;
        assert_eq!(shapes.len(), fs.len(), "one shape per frequency");
        for (i, s) in shapes.iter().enumerate() {
            assert!(!s.is_empty(), "shape {i} empty");
            assert!(s.iter().any(|v| v.abs() > 1e-9), "shape {i} is flat");
        }
        assert_ne!(
            shapes[0], shapes[1],
            "the first two shapes would animate identically"
        );
        // The static path through the same document still wants a load.
        let err = analyse_full(&d, Resolution::Size(1.5), now, None, false).expect_err("no loads");
        assert_eq!(err.0, "add a load");
        // And with a load, the same document carries the modes on the shared mesh.
        let doc = parse(OVERLAP);
        let a = analyse_full(&doc, Resolution::Size(3.0), now, Some(2), false).expect("analyse");
        let modes = a.modes.as_ref().expect("modes");
        assert_eq!(modes.frequencies.len(), 2);
        assert!(modes.frequencies.iter().all(|f| *f > 0.0));
        assert_eq!(modes.shapes.len(), 2, "one shape per requested mode");
        // provenance stays the static pipeline's: mesh + static solves (no modal time).
        assert!(
            (a.provenance.total_ms - a.provenance.mesh_ms - a.provenance.solve_ms).abs() < 50.0,
            "total {} ≠ mesh {} + solve {}",
            a.provenance.total_ms,
            a.provenance.mesh_ms,
            a.provenance.solve_ms
        );
    }

    /// Thermal flow through the pipeline (M14): a heated cantilever drives a "Steady"
    /// case beside the mechanical one — nodal temperature carries the stated face
    /// values at the region's nodes and the conduction report arrives; the mechanical
    /// cases carry neither; thermal cases run after mechanical ones; provenance counts
    /// the thermal leg.
    const THERMAL: &str = "\
name \"Heated bar\"
custommaterial alu e=70000 nu=0.33 a=2.3e-5 yield=250 density=2.7
material alu
box bar size=(40, 10, 10) at=(20, 5, 5)
region cold = bar.px
region hot = bar.nx
support clamp cold fixed=xyz
temperature root cold temp=20 case=\"Steady\"
temperature tip hot temp=90 case=\"Steady\"
load pull hot force=(10, 0, 0)
";

    #[test]
    fn thermal_case_runs_beside_the_mechanical_cases() {
        let d = parse(THERMAL);
        let a = analyse(&d, Resolution::Size(2.0), now).expect("analyse");
        let mech = a
            .cases
            .iter()
            .find(|c| c.name == "Load 1")
            .expect("load case");
        assert!(mech.temperature.is_none() && mech.conduction.is_none());
        let th = a
            .cases
            .iter()
            .find(|c| c.name == "Steady")
            .expect("thermal case");
        let th_ix = a.cases.iter().position(|c| c.name == "Steady").unwrap();
        assert!(
            th_ix > a.cases.iter().position(|c| c.name == "Load 1").unwrap(),
            "thermal cases run mechanical-first"
        );
        // Dirichlet faces: the fixed-end and hot-end nodes hold the stated values.
        let t = th.temperature.as_ref().expect("temperature field");
        let (mut cold, mut hot) = (None, None);
        for (n, p) in a.mesh.nodes.iter().enumerate() {
            if p[0] > 40.0 - 1e-9 {
                cold = Some((n, t[n]));
            } else if p[0] < 1e-9 {
                hot = Some((n, t[n]));
            }
        }
        let (_, tc) = cold.expect("cold-face node");
        let (_, thv) = hot.expect("hot-face node");
        assert!((tc - 20.0).abs() < 1e-9, "cold face {} °C", tc);
        assert!((thv - 90.0).abs() < 1e-9, "hot face {} °C", thv);
        // Laplace with linear face data: every interior node sits on the linear ramp
        // (hot at x=0, cold at x=40).
        for (tn, p) in a.mesh.nodes.iter().enumerate() {
            if p[0] > 1e-9 && p[0] < 40.0 - 1e-9 {
                let want = 90.0 - 70.0 * p[0] / 40.0;
                assert!(
                    (t[tn] - want).abs() < 0.5,
                    "node at {:.3} holds {} °C, linear ramp says {:.3}",
                    p[0],
                    t[tn],
                    want
                );
            }
        }
        let cr = th.conduction.as_ref().expect("conduction report");
        assert!(cr.converged && cr.iterations > 0);
        // The expansion solved for something measurable.
        assert!(
            th.max_displacement > 0.0,
            "thermal expansion displaced nothing"
        );
        // The thermal pseudo-load's own compliance: a(u,u) ≥ 0 for this converged solve.
        assert!(th.compliance > 0.0, "thermal compliance");
        // Provenance: the thermal leg is timed beside the static one.
        assert!(
            a.provenance.thermal_ms > 0.0
                && (a.provenance.total_ms
                    - a.provenance.mesh_ms
                    - a.provenance.solve_ms
                    - a.provenance.thermal_ms)
                    .abs()
                    < 50.0,
            "total {} ≠ mesh {} + solve {} + thermal {}",
            a.provenance.total_ms,
            a.provenance.mesh_ms,
            a.provenance.solve_ms,
            a.provenance.thermal_ms
        );
    }

    /// Two temperature statements in one case meeting at the shared edge of px and py:
    /// the shared nodes cannot carry both values — named, not silently merged.
    const TEMPERATURE_CLASH: &str = "\
name \"Clashing temperatures\"
custommaterial alu e=70000 nu=0.33 a=2.3e-5 yield=250 density=2.7
material alu
box bar size=(40, 10, 10) at=(20, 5, 5)
region right = bar.px
region top = bar.py
region root_face = bar.nx
support clamp root_face fixed=xyz
temperature cold right temp=20
temperature warm top temp=80
";

    #[test]
    fn temperature_clash_at_shared_edge_is_named() {
        let d = parse(TEMPERATURE_CLASH);
        let err = analyse(&d, Resolution::Size(2.0), now).expect_err("clash");
        assert!(err.0.contains("meet at shared surface nodes"), "{}", err.0);
        assert!(
            err.0.contains("'cold'") && err.0.contains("'warm'"),
            "{}",
            err.0
        );
    }

    /// A temperature region that never reaches the surface is named like a support's
    /// and a load's: a sphere buried inside the bar selects no boundary facet.
    const TEMPERATURE_ABSENT: &str = "\
name \"Absent temperature\"
custommaterial alu e=70000 nu=0.33 a=2.3e-5 yield=250 density=2.7
material alu
group g {
  box bar size=(40, 10, 10) at=(20, 5, 5)
  sphere inner r=2 at=(20, 5, 5)
}
region root_face = bar.nx
region ghost = inner.all
support clamp root_face fixed=xyz
temperature warm ghost temp=80
";

    #[test]
    fn temperature_off_the_surface_is_named() {
        let d = parse(TEMPERATURE_ABSENT);
        let err = analyse(&d, Resolution::Size(2.0), now).expect_err("no-touch");
        assert_eq!(
            err.0,
            "temperature 'warm': region 'ghost' does not touch the part's surface"
        );
    }

    /// Convection through the pipeline (§7 item 3): a fixed hot face at x=0 and an air
    /// band on x=40. The exact 1-D wall: flux q = (100−20)/(L/k + 1/h) = 80/50 = 1.6 with
    /// k = 1 (the solver's pin), so T = 100 − 1.6·x and the surface sits at 36 °C. The
    /// linear profile satisfies every discrete equation pointwise (the solve-level bar
    /// test proves the mechanism), so the pipeline must reproduce it to PCG accuracy.
    const CONVECTION: &str = "\
name \"Cooled bar\"
custommaterial alu e=70000 nu=0.33 a=2.3e-5 yield=250 density=2.7
material alu
box bar size=(40, 10, 10) at=(20, 5, 5)
region root_face = bar.nx
region air = bar.px
support clamp root_face fixed=xyz
temperature root root_face temp=100 case=\"Steady\"
convection air_band air h=0.1 tinf=20 case=\"Steady\"
";

    #[test]
    fn convection_band_drives_the_thermal_case() {
        let d = parse(CONVECTION);
        let a = analyse(&d, Resolution::Size(2.0), now).expect("analyse");
        let th = a
            .cases
            .iter()
            .find(|c| c.name == "Steady")
            .expect("thermal case");
        let t = th.temperature.as_ref().expect("temperature field");
        for (n, p) in a.mesh.nodes.iter().enumerate() {
            let want = 100.0 - 1.6 * p[0];
            assert!(
                (t[n] - want).abs() < 1e-6,
                "node at ({:.3}, {:.3}, {:.3}): {} °C, analytic wall says {:.4}",
                p[0],
                p[1],
                p[2],
                t[n],
                want
            );
        }
        // Free lateral faces stay insulated; the band's facets alone set the flux.
        let cr = th.conduction.as_ref().expect("conduction report");
        assert!(cr.converged && cr.iterations > 0);
        // The gradient field still drives measurable expansion.
        assert!(
            th.max_displacement > 0.0,
            "thermal expansion displaced nothing"
        );
    }

    /// The flux twin of CONVECTION: a prescribed inflow of q = 2 W/mm² on the far face
    /// drives T = 100 + 2x through the same bar, so the driven face sits at 180 °C.
    const HEATFLUX: &str = "\
name \"Heated bar\"
custommaterial alu e=70000 nu=0.33 a=2.3e-5 yield=250 density=2.7
material alu
box bar size=(40, 10, 10) at=(20, 5, 5)
region root_face = bar.nx
region hot = bar.px
support clamp root_face fixed=xyz
temperature root root_face temp=100 case=\"Steady\"
heatflux inflow hot q=2 case=\"Steady\"
";

    #[test]
    fn heatflux_band_drives_the_thermal_case() {
        let d = parse(HEATFLUX);
        let a = analyse(&d, Resolution::Size(2.0), now).expect("analyse");
        let th = a
            .cases
            .iter()
            .find(|c| c.name == "Steady")
            .expect("thermal case");
        let t = th.temperature.as_ref().expect("temperature field");
        let gt = th
            .grad_t_nodal
            .as_ref()
            .expect("nodal temperature gradient");
        assert_eq!(gt.len(), a.mesh.nodes.len() * 3);
        for (n, p) in a.mesh.nodes.iter().enumerate() {
            let want = 100.0 + 2.0 * p[0];
            assert!(
                (t[n] - want).abs() < 1e-6,
                "node at ({:.3}, {:.3}, {:.3}): {} °C, analytic wall says {:.4}",
                p[0],
                p[1],
                p[2],
                t[n],
                want
            );
            assert!(
                (gt[3 * n] - 2.0).abs() < 1e-5
                    && gt[3 * n + 1].abs() < 1e-5
                    && gt[3 * n + 2].abs() < 1e-5,
                "node {} grad_t = ({:.5}, {:.5}, {:.5}), expected (2, 0, 0)",
                n,
                gt[3 * n],
                gt[3 * n + 1],
                gt[3 * n + 2]
            );
        }
        let cr = th.conduction.as_ref().expect("conduction report");
        assert!(cr.converged && cr.iterations > 0);
        assert!(
            th.max_displacement > 0.0,
            "thermal expansion displaced nothing"
        );
    }

    /// A temperature and a convection may name the same region and case: the fixed value
    /// wins (its lift runs over the band's assembly, and all the band's nodes lie on the
    /// fixed face), so T ≡ 80 — the hot-wall-washed-by-coolant shape.
    const CONVECTION_CLAMPED: &str = "\
name \"Washed wall\"
custommaterial alu e=70000 nu=0.33 a=2.3e-5 yield=250 density=2.7
material alu
box bar size=(40, 10, 10) at=(20, 5, 5)
region root_face = bar.nx
region wash = bar.px
support clamp root_face fixed=xyz
temperature fixed_root wash temp=80 case=\"Steady\"
convection wash_band wash h=0.1 tinf=20 case=\"Steady\"
";

    #[test]
    fn temperature_wins_where_it_overlaps_a_convection() {
        let d = parse(CONVECTION_CLAMPED);
        let a = analyse(&d, Resolution::Size(2.0), now).expect("analyse");
        let th = a
            .cases
            .iter()
            .find(|c| c.name == "Steady")
            .expect("thermal case");
        let t = th.temperature.as_ref().expect("temperature field");
        let max_dev = t
            .iter()
            .zip(&a.mesh.nodes)
            .map(|(&tn, _)| (tn - 80.0).abs())
            .fold(0.0, f64::max);
        assert!(
            max_dev < 1e-6,
            "the fixed value must win on the band's own nodes; worst deviation {max_dev}"
        );
    }

    /// A convection whose region never reaches the surface is named like a temperature's.
    const CONVECTION_ABSENT: &str = "\
name \"Absent convection\"
custommaterial alu e=70000 nu=0.33 a=2.3e-5 yield=250 density=2.7
material alu
group g {
  box bar size=(40, 10, 10) at=(20, 5, 5)
  sphere inner r=2 at=(20, 5, 5)
}
region root_face = bar.nx
region ghost = inner.all
support clamp root_face fixed=xyz
convection bath ghost h=1e-5 tinf=50
";

    #[test]
    fn convection_off_the_surface_is_named() {
        let d = parse(CONVECTION_ABSENT);
        let err = analyse(&d, Resolution::Size(2.0), now).expect_err("no-touch");
        assert_eq!(
            err.0,
            "convection 'bath': region 'ghost' does not touch the part's surface"
        );
    }

    #[test]
    fn elastoplastic_secant_redistributes_notch_stress_and_increases_deflection() {
        let linear_fsm = "\
name \"Notched Clinch Neck Strip\"
let nonlinear_plastic = 1
custommaterial al5754 e=70000 nu=0.33 yield=110 density=2.67
material al5754
group g {
  box strip size=(24, 8, 4) at=(12, 4, 2)
  cylinder notch r=2.2 h=8 at=(12, 0, 2) subtract
}
region root_face = strip.nx
region tip_face = strip.px
support clamp root_face fixed=xyz
load pull tip_face force=(4200, 0, 0)
";
        // `let nonlinear_plastic = 1` without `solve plasticity=j2` must NOT silently switch
        // constitutive laws — only the typed `solve plasticity=j2` statement activates J2.
        let d_lin = parse(linear_fsm);
        let a_lin = analyse(&d_lin, Resolution::Size(2.0), now).expect("linear analyse");
        let c_lin = &a_lin.cases[0];
        assert!(
            c_lin.max_vm_elem > 110.0,
            "linear notch stress must exceed yield (110 MPa), got {}",
            c_lin.max_vm_elem
        );

        let nl_fsm = format!("{linear_fsm}solve plasticity=j2 hardening_n=0.18\n");
        let d_nl = parse(&nl_fsm);
        let a_nl = analyse(&d_nl, Resolution::Size(2.0), now).expect("nonlinear analyse");
        let c_nl = &a_nl.cases[0];

        // J2 secant hardening softens yielded elements (E_sec < E_0), increasing plastic deflection
        // and total PCG iterations relative to the single linear pass.
        assert!(
            c_nl.max_displacement > c_lin.max_displacement,
            "nonlinear elasto-plastic displacement ({}) must exceed linear elastic displacement ({})",
            c_nl.max_displacement,
            c_lin.max_displacement
        );
        assert!(
            c_nl.solve.iterations > c_lin.solve.iterations,
            "secant passes must accumulate iterations ({} vs {})",
            c_nl.solve.iterations,
            c_lin.solve.iterations
        );
        assert!(
            c_lin.plastic_strain_elem.iter().all(|&p| p == 0.0),
            "linear case must have zero plastic strain"
        );
        let max_ep = c_nl.plastic_strain_elem.iter().cloned().fold(0.0, f64::max);
        assert!(
            max_ep > 0.0,
            "nonlinear case must record positive equivalent plastic strain (%), got {max_ep}"
        );
    }

    #[test]
    fn t19_and_a19_clinching_models_solve_at_coarse_and_medium() {
        let t19_src = include_str!(
            "../../../examples/tutorials/T19-sheet-metal-clinching-slock-nonlinear-fem.fsm"
        );
        let a19_src =
            include_str!("../../../examples/analytic/A19-sheet-metal-clinching-lee-kim-breda.fsm");
        // Also verify the legacy round=0.8 thin-edge variant at mobile COARSE_DOFS (12_000)
        let legacy_rounded = "\
name \"Legacy T19 Rounded\"
custommaterial al5754_clinch e=70000 nu=0.33 a=2.3e-5 yield=65 density=2.67
material al5754_clinch
box lower_sheet size=(24, 22, 3.0) at=(0, 0, 1.5) round=0.8
cylinder die_button r=4.6 h=2.4 at=(0, 0, -0.4)
cylinder upper_boss r=4.2 h=2.6 at=(0, 0, 3.4)
cylinder punch_pit r=2.6 h=3.85 at=(0, 0, 3.55) subtract
cylinder die_anvil_recess r=2.2 h=0.8 at=(0, 0, -1.4) subtract
region lower_clamp = lower_sheet.nx + lower_sheet.px
region upper_pull_ring = upper_boss.top
support die_fixture lower_clamp fixed=xyz
load cross_tension upper_pull_ring force=(0, 0, 2400)
";
        let d_leg = parse(legacy_rounded);
        let r_leg = analyse(&d_leg, Resolution::Dofs(12_000), now)
            .expect("legacy rounded T19 at 12_000 DOFs");
        assert!(r_leg.cases[0].solve.converged);

        for (label, src) in [("T19", t19_src), ("A19", a19_src)] {
            let doc = fsm::parse(src).expect("valid .fsm file");
            let res_coarse = analyse(&doc, Resolution::Dofs(12_000), now)
                .unwrap_or_else(|e| panic!("{label} failed at Coarse (12k): {e:?}"));
            assert!(
                res_coarse.cases[0].solve.converged,
                "{label} coarse converged"
            );
            assert!(
                res_coarse.cases[0].max_displacement > 0.0,
                "{label} coarse displacement > 0"
            );
            let res_med = analyse(&doc, Resolution::Dofs(25_000), now)
                .unwrap_or_else(|e| panic!("{label} failed at Medium (25k): {e:?}"));
            assert!(res_med.cases[0].solve.converged, "{label} medium converged");
            assert!(
                res_med.cases[0].max_vm_elem > 10.0,
                "{label} medium vm > 10 MPa"
            );
        }
    }

    #[test]
    fn typed_j2_plasticity_statement_drives_elastoplastic_solver_without_magic_lets() {
        let base_fsm = "\
fieldsmith 1
name \"Typed J2 Strip\"
custommaterial al5754 e=70000 nu=0.33 yield=95 density=2.67 hardening_n=0.20 hardening_k=390
material al5754
group g {
  box strip size=(24, 8, 4) at=(12, 4, 2)
  cylinder notch r=2.2 h=8 at=(12, 0, 2) subtract
}
region root_face = strip.nx
region tip_face = strip.px
support clamp root_face fixed=xyz
load pull tip_face force=(4200, 0, 0)
";
        let d_lin = fsm::parse(base_fsm).expect("parse linear");
        let a_lin = analyse(&d_lin, Resolution::Size(2.0), now).expect("linear");

        let j2_fsm = format!("{base_fsm}solve plasticity=j2\n");
        let d_j2 = fsm::parse(&j2_fsm).expect("parse j2");
        assert!(
            d_j2.lets.is_empty(),
            "must not rely on any magic let variables"
        );
        let a_j2 = analyse(&d_j2, Resolution::Size(2.0), now).expect("j2 solve");

        assert!(a_j2.cases[0].max_displacement > a_lin.cases[0].max_displacement);
        assert!(
            a_j2.cases[0].plastic_strain_elem.iter().any(|&ep| ep > 0.0),
            "typed solve plasticity=j2 must populate plastic_strain_elem"
        );
    }

    #[test]
    fn fluid_role_material_volumes_are_excluded_from_solid_fea_mesh_and_mass() {
        let with_fake_solid_tin = "\
fieldsmith 1
name \"Refractory Trough + Tin Pool\"
material ss316l
custommaterial molten_tin e=1200 nu=0.45 yield=18 density=6.50 a=0.00009
box trough size=(40, 20, 10) at=(0, 0, 5)
box cavity size=(32, 14, 6) at=(0, 0, 8) subtract
box tin_pool size=(30, 12, 4) at=(0, 0, 7)
material molten_tin on tin_pool
region base = trough.nz
region rim = trough.pz
support fix_base base fixed=xyz
load rim_load rim force=(0, 0, -2000)
";
        let with_fluid_tin = with_fake_solid_tin.replace(
            "custommaterial molten_tin e=1200 nu=0.45 yield=18 density=6.50 a=0.00009",
            "custommaterial molten_tin e=1200 nu=0.45 yield=18 density=6.50 role=fluid",
        );

        let d_fake = fsm::parse(with_fake_solid_tin).expect("parse fake");
        let d_fluid = fsm::parse(&with_fluid_tin).expect("parse fluid");
        assert!(d_fluid.validate().is_empty(), "{:?}", d_fluid.validate());

        let a_fake = analyse(&d_fake, Resolution::Size(2.5), now).expect("solve fake");
        let a_fluid = analyse(&d_fluid, Resolution::Size(2.5), now).expect("solve fluid");

        // Excluding the 30*12*4 = 1440 mm^3 @ 6.50 g/cm^3 (~9.36 g) molten_tin pool reduces solid structural mass!
        assert!(
            a_fluid.mass_g + 8.0 < a_fake.mass_g,
            "expected fluid-excluded solid mass ({:.2} g) to drop by ~9.36 g vs fake solid ({:.2} g)",
            a_fluid.mass_g,
            a_fake.mass_g
        );
    }

    #[test]
    fn hydrostatic_pressure_fn_and_spatial_thermal_bcs_match_analytic_integrals() {
        // Wall x = 0 on [0, 4] × [0, 10] × [0, 20]:
        // Hydrostatic pressure p(z) = 0.5·(20 − z) MPa (10 MPa at bottom z = 0, 0 at top z = 20):
        // - Exact F_x = 10 · ∫_0^20 0.5·(20 − z) dz = 1000 N
        // - Exact centre of pressure z_cp = H / 3 = 20 / 3 mm => M_y = 20_000 / 3 N·mm
        //   (uniform 5 MPa would wrongly give M_y = 10_000 N·mm).
        let src = "\
fieldsmith 1
name \"Hydrostatic Wall + Spatial Conduction\"
material ss316l
let h_top = 20
box wall size=(4, 10, 20) at=(2, 5, 10)
region base = wall.nz
region wet = wall.nx
region dry = wall.px
support fix_base base fixed=xyz
load hydro wet pressure=5 pressure_fn=\"0.5 * (h_top - z)\" case=\"Hydro\"
temperature hot_grad wet temp=60 temp_fn=\"20 + 4 * z\" case=\"Thermal\"
convection cool_side dry h=0.05 tinf=20 h_fn=\"0.02 + 0.003 * z\" tinf_fn=\"20 + 0.5 * z\" case=\"Thermal\"
solve tref=20
";
        let doc = fsm::parse(src).expect("parse spatial BC doc");
        assert!(doc.validate().is_empty(), "{:?}", doc.validate());
        let res = analyse(&doc, Resolution::Size(2.5), now).expect("solve spatial BCs");
        let hydro = res.cases.iter().find(|c| c.name == "Hydro").expect("Hydro");
        let rep = &hydro.load_reports[0];
        let want_fx = 1000.0;
        let want_my = 20_000.0 / 3.0;
        let want_mz = -5000.0;
        assert!(
            (rep.resultant[0] - want_fx).abs() / want_fx < 0.02,
            "F_x = {:.3} N vs {want_fx} N",
            rep.resultant[0]
        );
        assert!(
            (rep.moment[1] - want_my).abs() / want_my < 0.03,
            "M_y = {:.2} N·mm vs hydrostatic {want_my:.2} N·mm",
            rep.moment[1]
        );
        assert!(
            (rep.moment[2] - want_mz).abs() / want_mz.abs() < 0.03,
            "M_z = {:.2} N·mm vs {want_mz:.2} N·mm",
            rep.moment[2]
        );

        let therm = res
            .cases
            .iter()
            .find(|c| c.name == "Thermal")
            .expect("Thermal");
        assert!(therm.solve.converged);
        let temps = therm.temperature.as_ref().expect("temps");
        for (p, &ti) in res.mesh.nodes.iter().zip(temps.iter()) {
            if p[0].abs() < 1e-6 {
                let want = 20.0 + 4.0 * p[2];
                assert!(
                    (ti - want).abs() < 1e-6,
                    "Dirichlet temp_fn at z={}: got {ti}, want {want}",
                    p[2]
                );
            }
        }
    }
}
