//! The versioned request/response envelope (GOAL v0.4 section C): one JSON request in,
//! one JSON envelope out. `apiv` 1. The request is strict — unknown top-level keys are
//! refused (`deny_unknown_fields`); the question enum is internally tagged, which serde
//! cannot make strict, so unknown keys INSIDE a question are silently ignored — a named
//! serde limitation, stated here and in the V22 notes, so the gap is contract rather
//! than accident.

use fieldsmith_core::calibrate::CalibrationReport;
use fieldsmith_core::contracts::VerificationReport;
use fieldsmith_core::optimise::{OptObjective, OptimisationReport};
use fieldsmith_core::overhang::OverhangReport;
use fieldsmith_core::rung::RungRecord;
use fieldsmith_core::sensitivity::SensitivityReport;
use fieldsmith_core::transient::TransientCaseReport;
use fieldsmith_core::uq::UqReport;
use fieldsmith_core::{CaseResult, Provenance};
use fieldsmith_doc::clinching::{ClinchingSpec, ClinchingSweepAnalysis};
use fieldsmith_doc::fixings::{
    FailureDistributionFit, FailureSampleRow, FixingEnvelopeInput, FixingEnvelopeReport,
    OpenStandardBenchmark, SnapFitMechanicsReport,
};
use fieldsmith_doc::{ObserveSpec, UncertaintySpec};

use crate::question::{Met, Projection, Unmet};
use serde::{Deserialize, Serialize};

/// The envelope contract version. Bumping it is a named change — v2 (2026-10-14, M16)
/// adds the `sweep` question: `{"kind": "sweep", "param": "<id>.<attr>[.<n>]",
/// "values": [...], …}` with the per-point rungs/tolerance defaults, and (2026-10-18)
/// the sweep param may also be a bare `let` name, which recomputes the expressions
/// that reference it at each point. v1 requests are refused with a line naming the
/// change; see `respond`.
pub const APIV: u32 = 2;

// ---------------------------------------------------------------- request ----

/// One API request: the document and one question about it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    /// Envelope version the request speaks; must equal [`APIV`].
    pub apiv: u32,
    /// .fsm source text. Exactly one of `doc` / `docz` must be present; a `doc`
    /// carries no mesh grids, so a mesh document's grids must already be in the
    /// calling process's registry (or the request is refused — see [`crate::respond`]).
    #[serde(default)]
    pub doc: Option<String>,
    /// base64 `.fsmz` bytes (grids included; canonical padding required, whitespace
    /// between groups tolerated).
    #[serde(default)]
    pub docz: Option<String>,
    pub question: QuestionSpec,
}

/// The question about the document — the grammar the CLI's solver flags declare.
/// Exact one-of-a-kind: a request can ask one question.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QuestionSpec {
    /// The declared-question ladder. `rungs` default [`crate::question::DEFAULT_RUNGS`],
    /// `tolerance` the CLI's `--tolerance` string form, `budget` the CLI's `--budget`
    /// form (`30s`, `2m`).
    Ladder {
        #[serde(default)]
        rungs: Option<Vec<usize>>,
        #[serde(default)]
        tolerance: Option<String>,
        #[serde(default)]
        budget: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        equilibrate: bool,
    },
    /// One static solve at the stated resolution (`dofs` target, or explicit `h` mm;
    /// default like the CLI: 150_000 DOF).
    Solve {
        #[serde(default)]
        dofs: Option<usize>,
        #[serde(default)]
        h: Option<f64>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        equilibrate: bool,
    },
    /// `n` natural frequencies at the stated resolution (no load solving: loads are
    /// ignored the same way the CLI says, supports still apply).
    Modes {
        #[serde(alias = "modes")]
        n: usize,
        #[serde(default)]
        dofs: Option<usize>,
        #[serde(default)]
        h: Option<f64>,
    },
    /// The sweep (M16): one named numeric document parameter, one stated list of values.
    /// Each value is applied to a copy of the document and asks the same ladder question
    /// at it — `rungs` / `tolerance` default like [`Ladder`] and apply to EVERY point;
    /// a per-point budget is outside this grammar (each point runs to its tolerance or
    /// a shared schedule's cap). The param must resolve against the parsed document
    /// (unknown id, non-numeric attr: request error naming what failed, see
    /// `fieldsmith_doc::param`); it may be a statement attribute `id.attr.n` or a bare
    /// `let` name. A bare `let` drives whole expressions — a dotted attribute a `let`
    /// writes is refused with "sweep the let that drives it".
    Sweep {
        param: String,
        values: Vec<f64>,
        #[serde(default)]
        rungs: Option<Vec<usize>>,
        #[serde(default)]
        tolerance: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        equilibrate: bool,
    },
    /// Exact-gradient surface overhang analysis (`M23`, `V45`) at mesh spacing `h` (mm,
    /// default `0.25`), build orientation `build` (`[bx, by, bz]`, default `[0, 0, 1]`),
    /// and threshold angle `threshold_deg` from build vertical (degrees, default `45`).
    Overhang {
        #[serde(default)]
        h: Option<f64>,
        #[serde(default)]
        build: Option<[f64; 3]>,
        #[serde(default)]
        threshold_deg: Option<f64>,
    },
    /// Unified `@assert` / `assert` contract verification on the document: returns
    /// `status: ok` when every contract passes and `status: refusal` when one or more
    /// contracts fail.
    Verify {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dofs: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        h: Option<f64>,
    },
    /// General 3D parameter sensitivity derivatives (`∂C/∂p`, `∂m/∂p`, `∂u_max/∂p`,
    /// `∂σ_vM/∂p`) across `params` (or all non-derived `let` variables when omitted).
    Sensitivity {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        params: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dofs: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        h: Option<f64>,
    },
    /// Contract-constrained 3D continuum & coupled 0D/1D+3D parameter optimiser (`V63`):
    /// minimises `objective` (`mass_g` default) subject to all `.fsm` `assert` contracts,
    /// returning `status: ok` when every contract passes at the optimised design and
    /// `status: refusal` when one or more contracts remain violated.
    Optimise {
        #[serde(default)]
        objective: OptObjective,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        params: Vec<String>,
        #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
        bounds: std::collections::BTreeMap<String, [f64; 2]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_iters: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dofs: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        h: Option<f64>,
    },
    /// `O(1)`-solve 3D continuum epistemic uncertainty quantification (`V63`):
    /// propagates `uncertainties` (or `doc.uncertainties` + `system` `epistemic` closures when
    /// omitted) across `metrics` via discrete adjoint sensitivities, returning `p10`, `p50`,
    /// `p90`, `std_dev`, and ranked `variance_share` contributors.
    Uq {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        uncertainties: Vec<UncertaintySpec>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        metrics: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dofs: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        h: Option<f64>,
    },
    /// First-principles fastener / preloaded joint / snap-fit mechanics & Weibull coupon regression (`V63`).
    Fixing {
        #[serde(default)]
        input: FixingEnvelopeInput,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        samples: Vec<FailureSampleRow>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_pf: Option<f64>,
    },
    /// Sheet-metal clinching (Lee–Kim / Breda / Varis / Neuber–Hencky) process-window analysis (`V63`).
    Clinching {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        spec: Option<ClinchingSpec>,
    },
    /// 3D P2 transient thermo-elastic conduction (`BDF2`) & thermal-shock stress trajectory (`V63`).
    Transient {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        t_end: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        steps: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        t_init: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dofs: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        h: Option<f64>,
    },
    /// Adjoint Gauss–Newton / Levenberg–Marquardt Bayesian MAP inverse calibration & Laplace
    /// posterior synthesis (`V63`, `VISION.md §5.2 V.1`): fuses `observations` (or
    /// `doc.observations`) with `priors` (or `doc.uncertainties` + `system` `epistemic` closures)
    /// and returns calibrated parameter means, narrowed posterior standard deviations, and
    /// `calibrated_fsm`.
    Calibrate {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        params: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        observations: Vec<ObserveSpec>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        priors: Vec<UncertaintySpec>,
        #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
        bounds: std::collections::BTreeMap<String, [f64; 2]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_iters: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dofs: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        h: Option<f64>,
    },
}

// --------------------------------------------------------------- response ----

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// The question was answered (including a declared-tolerance met answer).
    Ok,
    /// The tolerance was declared and the rungs did not meet it — a refusal is an
    /// honest answer, not a failure (exit 0 at the one-shot; 3 at the CLI).
    Refusal,
    /// Request error (bad request, setup error): `error` names it.
    Error,
}

/// One API envelope.
#[derive(Debug, Serialize)]
pub struct Response {
    /// The envelope version this response speaks (always [`APIV`]).
    pub apiv: u32,
    /// The engine that answered (rows/reporting pin it; see store::engine_identity).
    pub engine: String,
    pub status: Status,
    /// The document's name, once the request parsed far enough to load it.
    pub name: Option<String>,
    /// Echo of the request's question (every envelope whose request at least parsed).
    pub question: Option<QuestionSpec>,
    /// Document material warnings (the CLI prints them on stderr).
    pub warnings: Vec<String>,
    /// Present for the ladder question.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<OutcomeJson>,
    /// Present for the solve / modes questions.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub single: Option<SingleResult>,
    /// Present for the sweep question: one point per stated value, in order.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sweep: Option<SweepJson>,
    /// Present for the overhang question (`M23`, `V45`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overhang: Option<OverhangReport>,
    /// Present for the verify question (`V63`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verification: Option<VerificationReport>,
    /// Present for the sensitivity question (`V63`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sensitivity: Option<SensitivityReport>,
    /// Present for the contract-constrained optimise question (`V63`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub optimisation: Option<OptimisationReport>,
    /// Present for the epistemic uncertainty quantification question (`V63`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uq: Option<UqReport>,
    /// Present for the fastener / preloaded joint / snap-fit mechanics question (`V63`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fixing: Option<FixingAnalysisBundle>,
    /// Present for the sheet-metal clinching process-window question (`V63`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clinching: Option<ClinchingSweepAnalysis>,
    /// Present for the 3D P2 transient thermo-elastic question (`V63`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transient: Option<TransientBundle>,
    /// Present for the Bayesian MAP calibration question (`V63`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub calibration: Option<CalibrationReport>,
    /// Named error for `status: error`.
    pub error: Option<String>,
}

/// Complete transient thermo-elastic answer returned for [`QuestionSpec::Transient`].
#[derive(Debug, Serialize)]
pub struct TransientBundle {
    pub provenance: Provenance,
    pub cases: Vec<TransientCaseReport>,
}

/// Complete fastener & joint mechanics answer returned for [`QuestionSpec::Fixing`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FixingAnalysisBundle {
    pub envelope: FixingEnvelopeReport,
    pub benchmarks: Vec<OpenStandardBenchmark>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snap_fit: Option<SnapFitMechanicsReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure_fit: Option<FailureDistributionFit>,
}

/// The ladder answer: records, totals, costs, notes, and the met/refusal components.
#[derive(Debug, Serialize)]
pub struct OutcomeJson {
    /// One record per rung actually bought, in schedule order.
    pub records: Vec<RungRecord>,
    /// Sum of the rungs' host-measured wall times, ms.
    pub total_ms: f64,
    /// Active field leaves of the document (the store row's complexity proxy).
    pub field_leaves: usize,
    /// Cost fit over the rungs actually run (≥2 rungs); the CLI's prose prints the
    /// same numbers.
    pub cost_fit: Option<FitJson>,
    /// The schedule entries the answer did not buy, with their projections.
    pub projections: Vec<Projection>,
    /// Notes made while the ladder ran (e.g. a buyable rung with no cost estimate).
    pub notes: Vec<String>,
    /// The early-stop reason when the budget cut the ladder.
    pub stop_reason: Option<String>,
    /// Tolerance met: which rung and the change that met it.
    pub met: Option<Met>,
    /// Tolerance declared and unmet: the refusal's components.
    pub unmet: Option<Unmet>,
    /// The refusal sentence (the CLI prints "refusal: …" with the same text — one
    /// composition, two presentations).
    pub refusal: Option<String>,
}

/// The cost fit's envelope form (CostFit fields, `residual` renamed to make the
/// relative meaning explicit; serde_json never sees the struct itself).
#[derive(Debug, Serialize)]
pub struct FitJson {
    /// Slope in log–log space (wall ∝ DOF^exponent).
    pub exponent: f64,
    /// Wall time (ms) at 1 DOF — the fit's scale.
    pub ms_at_unit: f64,
    /// Max relative deviation over the fitted points; `null` with exactly two rungs
    /// (the fit is exact by construction, unmeasured).
    pub residual_rel: Option<f64>,
}

/// A one-rung answer: the provenance, the case results (thermal cases carry their
/// nodal temperature array), the modes question's frequencies, and — when the
/// document carries a `fill` statement — the graded fill re-solve summary.
#[derive(Debug, Serialize)]
pub struct SingleResult {
    pub provenance: Provenance,
    pub cases: Vec<CaseResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modes: Option<ModesJson>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peel: Option<PeelSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub graded: Option<GradedSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transient: Vec<TransientCaseReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<fieldsmith_core::declarative_system::DeclarativeSystemVisual>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<fieldsmith_core::channel::CoupledChannelResult>,
}

/// Solid inter-layer peel and mass summary attached to [`SingleResult`] when `solve build=(...)`
/// is set on a solid document.
#[derive(Debug, Serialize)]
pub struct PeelSummary {
    pub mass_g: f64,
    pub yield_strength: f64,
    pub yield_z: f64,
    pub shear_z: f64,
    pub build_angles: [f64; 2],
    pub best_build_angles: [f64; 2],
    pub min_peak_peel: f64,
    pub worst_build_angles: [f64; 2],
    pub max_peak_peel: f64,
    pub max_layer_peel: Vec<f64>,
}

/// Graded fill re-solve summary attached to [`SingleResult`] when `doc.fill` is present.
#[derive(Debug, Serialize)]
pub struct GradedSummary {
    pub mass_g: f64,
    pub solid_mass_g: f64,
    pub rho_design: [f64; 2],
    pub sigma_ref: f64,
    pub yield_strength: f64,
    pub yield_z: f64,
    pub shear_z: f64,
    pub build_angles: [f64; 2],
    pub best_build_angles: [f64; 2],
    pub min_peak_peel: f64,
    pub worst_build_angles: [f64; 2],
    pub max_peak_peel: f64,
    pub yield_utilization: Vec<Option<f64>>,
    pub buckling_utilization: Vec<f64>,
    pub max_layer_peel: Vec<f64>,
    pub strength_coef: f64,
    pub strength_exp: f64,
    pub buckling_coef: f64,
    pub buckling_exp: f64,
    pub lattice_adjoint_sensitivity_sum: Vec<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hx: Option<fieldsmith_core::porous_hx::TpmsHxReport>,
    pub fill_ms: f64,
    pub solve_ms: f64,
}

/// The modes question's answer.
#[derive(Debug, Serialize)]
pub struct ModesJson {
    /// The n the request asked for (the solver may return fewer on degenerate docs).
    pub n_requested: usize,
    /// Natural frequencies, Hz, in order.
    pub frequencies_hz: Vec<f64>,
}

/// The sweep question's answer: the addressed parameter, the stated values, and one
/// point per value in order (each point's rungs, boxes, costs and tolerance verdict as
/// its own [`OutcomeJson`]). `total_ms` is the sum of the per-point rung walls (the
/// host's own envelope wall around all points is not part of the honest contract —
/// every other envelope names billed rung time, not caller overhead).
#[derive(Debug, Serialize)]
pub struct SweepJson {
    /// The parameter address exactly as the request stated it.
    pub param: String,
    /// The values, in request order (the points are in the same order).
    pub values: Vec<f64>,
    /// One answer per value, in request order.
    pub points: Vec<SweepPoint>,
}

/// One sweep point: the value applied to the document copy, and that point's own
/// declared-question outcome (its last rung's tracked values are what the CSV takes).
#[derive(Debug, Serialize)]
pub struct SweepPoint {
    pub value: f64,
    pub outcome: OutcomeJson,
}
