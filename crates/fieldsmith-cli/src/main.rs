//! `fieldsmith` — run any Fieldsmith stage headless.
//!
//! ```text
//! fieldsmith check  FILE.fsm            parse + validate, print a summary
//! fieldsmith print  FILE.fsm            canonical .fsm on stdout
//! fieldsmith json   FILE.fsm            document as JSON
//! fieldsmith volume FILE.fsm [--h MM]   field volume with error estimate
//! fieldsmith glsl   FILE.fsm            generated preview shader
//! fieldsmith solve  FILE.fsm            mesh and solve the current setup
//! fieldsmith export FILE.fsm --stl X [--3mf Y] [--h MM] [--solid] [--adaptive]
//! ```

use fieldsmith_api::b64;
use fieldsmith_api::question;
use fieldsmith_api::question::{clock, parse_budget, DEFAULT_RUNGS};
use fieldsmith_api::schema::{QuestionSpec, APIV};
use fieldsmith_api::store;
use fieldsmith_core::import::{import_mesh, ImportOpts};
use fieldsmith_core::rung::{CostFit, RungRecord, Tolerance};
use fieldsmith_core::sensitivity::compute_sensitivities;
use fieldsmith_core::{
    analyse, analyse_modes, fill::graded, fsmz, CaseResult, ModalRun, Resolution,
};
use fieldsmith_doc::{fsm, Document, NodeKind};
use fieldsmith_field::meshfield::{key_from_hex, lookup};
use fieldsmith_field::{expr, glsl, volume};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};

use store::{Row, CSV_HEADER};

const USAGE: &str =
    "usage: fieldsmith <import|check|print|json|volume|glsl|solve|export|machine> FILE [options]
       fieldsmith costs
       fieldsmith api

  check   parse and validate a document
  print   print the canonical .fsm form
  json    print the document as JSON
  volume  integrate the field volume   [--h <spacing mm>]
  glsl    print the generated preview shader
  machine solve the CNC machine digital twin in a `machine` block (compliance map,
          modes, deflection pre-compensation)   [--gcode <path>] [--out <compensated.gcode>]
  costs   print the record row(s) of the last rung run as the data/costs/
          CSV — a redaction preview: exactly what a contribution PR would
          add, writes nothing, shape-only fields only
  api     read one JSON request on stdin, write one JSON envelope on
          stdout — ok and refusal both exit 0 (a refusal is an answer);
          a processing error is status:error, exit 2. The questions are
          the solver's same grammar: ladder (rungs/tolerance/budget),
          solve, modes, sweep (M16). Reads the costs store for seeding;
          [--csv FILE] writes the sweep answer as one CSV row per
          point (value,dofs,elements,wall_ms,deflection_mm,vm_mpa,
          compliance_nmm,deflection_change_rel,vm_change_rel,
          compliance_change_rel,status — the last rung's numbers); a
          non-sweep envelope is a named error and
          writes nothing.
  session FILE [--bind A] [--port N] [--once] [--rate R]
          host M15 jobs for a worker: bind (default 127.0.0.1),
          print an enrolment token ONCE (the host's Noise static key
          plus a pre-shared key — a credential), then take jobs over
          the Noise channel and print each answer (the API envelope)
          verbatim with the host wall time. Question flags are the
          solve verb's (--rungs/--tolerance/--budget/--dofs/--h/
          --modes) under the same mutual-exclusion rules; the request
          carries the document as a .fsmz built at send time.
          --rate R prices each rung: R (per hour) × measured rung
          wall. --once serves a single job and exits.
  worker  enrol T host:port — store the session's token (mode 0600,
          ~/.config/fieldsmith/worker-token.json; FIELDSMITH_TOKEN_DIR
          to move it). T is a credential and is never echoed back.
  worker  [--once] [--artifacts DIR]
          connect outbound only to the enrolled host (Noise_XXpsk3 via
          snow; the worker listens on no port) and serve jobs: the
          answer travels back through the encrypted channel. stdout
          names sizes and times, never geometry or fields.
          --artifacts DIR writes each response verbatim plus the
          shape-only cost rows (platform \"worker\", this machine's own
          identity) — the only directory anything is written to.
          --once serves a single job and exits.
  solve   mesh and solve               [--h <mm> | --dofs <n>] [--report] [--verify]
                                        [--sensitivity] [--calibrate]
          [--modes <n>] first n natural frequencies instead of the
          static cases: loads are ignored (supports still apply) and
          the solve is modal-only; fill documents are excluded
          (documents with a fill statement also get the graded re-solve)
          [--tolerance Q:U] declared-tolerance mode: refine down the rung
          schedule until the rung-to-rung change sits inside the box;
          Q is deflection|vm, U is mm|mpa|% (% is against the current
          rung's value) — e.g. deflection:0.1mm, deflection:1%, vm:2.5mpa.
          [--budget TIME] declared-budget mode: rungs run while measured
          elapsed plus the projected next rung (fit over the rungs so
          far, residual stated) stays inside TIME, e.g. 30s, 2m.
          [--rungs N,N,...] override the schedule (default 30000,150000,
          750000 DOF). Both modes answer with per-rung records; a box
          the rungs cannot meet is a named refusal and exit code 3
          (ordinary failures exit 1). Rungs record to the local costs
          store (~/.local/state/fieldsmith/costs.jsonl by default,
          FIELDSMITH_COSTS_STORE to move it); [--no-store] skips writing.
          The ladder runs the solid path: fill documents and --modes are
          refused alongside these flags.
  export  write a printable mesh       [--stl PATH] [--3mf PATH]
          [--h <mesh spacing mm>] (default 0.25); [--solid] exports the
          body without the fill; fill documents build the graded part
          and report its volume against the field volume.
          [--adaptive] meshes with adaptive dual contouring (finer only
          near the surface; needed for the 0.1 mm budget, carries the
          defect classes measured in V8)
  import  mesh an external part         [--out OUT.fsm] [--units m|mm|cm|in]
                                        [--up y|z] [--voxel MM] [--step-chord MM]
          SRC is a .glb, .stl, .obj, .3mf, .step or .stp file. STEP B-reps are
          tessellated from their analytic faces (planes, cylinders, spheres,
          cones, tori, B-splines) at the chord tolerance (--step-chord, mm
          sagitta, default derived from the model's size). Writes OUT.fsm
          (default: the
          source stem in the working directory) plus the .fsmz sidecar
          that stores its grids; volume/solve/export of the written
          document need that sidecar beside the .fsm.";

// The rung schedule the declared-question modes walk by default lives in the API
// crate (`fieldsmith_api::question::DEFAULT_RUNGS`, imported above): one schedule,
// both presentation verbs.

/// Set when a declared question ends in a refusal: run() returns Ok (the refusal is an
/// honest answer, printed as such) and main exits 3 instead of 0 (GOAL v0.4 section A).
static REFUSED: AtomicBool = AtomicBool::new(false);
const REFUSAL_EXIT: u8 = 3;

/// Set when the `api` verb's envelope is a processing error: the body is still printed
/// (the envelope answers) and main exits 2, so a script that parses stdout is not left
/// exit-0 on a bad request (GOAL section C).
static API_ERR: AtomicBool = AtomicBool::new(false);

/// Load a document for the headless verbs. A `.fsmz` is read whole (grids included); a
/// plain `.fsm` hydrates its mesh grids from a same-stem `.fsmz` sibling when one sits
/// next to it — the text format carries no grids. A mesh document without its sidecar is
/// fine to inspect (`check`/`print`/`json`); the geometry verbs refuse it.
fn load(path: &str) -> Result<Document, String> {
    if path.ends_with(".fsmz") {
        let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
        return fsmz::load(&bytes)
            .map(|l| l.doc)
            .map_err(|e| format!("{path}: {e}"));
    }
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let doc = fsm::parse(&text).map_err(|e| format!("{path}:{}: {}", e.line, e.message))?;
    if doc
        .root
        .iter()
        .any(|n| matches!(n.kind, NodeKind::Mesh { .. }))
    {
        let sidecar = std::path::Path::new(path).with_extension("fsmz");
        match std::fs::read(&sidecar) {
            Ok(bytes) => {
                fsmz::load(&bytes).map_err(|e| format!("{}: {e}", sidecar.display()))?;
            }
            Err(_) => eprintln!(
                "warning: {} holds mesh nodes but its .fsmz sidecar is missing; \
                 geometry verbs will refuse it",
                path
            ),
        }
    }
    Ok(doc)
}

/// Hashes of the document's mesh nodes whose registry grids are not present (an extend's
/// swept grid hydrates at compile time, so only the parent meshes can be checked here).
fn missing_grids(doc: &Document) -> Vec<String> {
    doc.root
        .iter()
        .filter_map(|n| match &n.kind {
            NodeKind::Mesh { hash, .. } => Some(hash.clone()),
            _ => None,
        })
        .filter(|h| lookup(key_from_hex(h)).is_none())
        .collect()
}

fn opt(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn run(args: &[String]) -> Result<(), String> {
    // costs takes no document — it reads the shape-only store and prints what a
    // contribution PR would add. It loads nothing, solves nothing, writes nothing.
    if args.first().map(|c| c.as_str()) == Some("costs") {
        return costs_cmd(args);
    }
    // api likewise takes no document path — the request itself carries the document.
    if args.first().map(|c| c.as_str()) == Some("api") {
        return api_cmd(args);
    }
    // worker takes no document — the stored enrolment token carries the connection.
    if args.first().map(|c| c.as_str()) == Some("worker") {
        return worker_cmd(args);
    }
    let cmd = match args.first() {
        Some(c) => c.as_str(),
        None => return Err(USAGE.into()),
    };
    let path = {
        let mut found = None;
        let mut i = 1;
        while i < args.len() {
            let a = args[i].as_str();
            if a == "--verify" || a == "--converge" || a == "--overhang" || a == "--json" {
                i += 1;
            } else if a.starts_with("--") {
                i += 2;
            } else {
                found = Some(a);
                break;
            }
        }
        match found {
            Some(p) => p,
            None => return Err(USAGE.into()),
        }
    };
    if cmd == "import" {
        return import_cmd(path, args);
    }
    let doc = load(path)?;
    // Only the inspection verbs work without the grid registry: everything that evaluates
    // the body would silently see an all-outside field.
    match cmd {
        "check" | "print" | "json" if !args.iter().any(|a| a == "--overhang") => {}
        "machine" => {}
        _ => {
            let missing = missing_grids(&doc);
            if !missing.is_empty() {
                return Err(format!(
                    "mesh grid{} {} {} not loaded — the .fsmz sidecar must sit beside the \
                     .fsm (import the source again, or ship the sidecar)",
                    if missing.len() == 1 { "" } else { "s" },
                    missing.join(", "),
                    if missing.len() == 1 { "is" } else { "are" }
                ));
            }
        }
    }
    match cmd {
        "session" => session_cmd(&doc, args),
        "check" => {
            let problems = doc.validate();
            let thermal_cases: std::collections::BTreeSet<&str> =
                doc.temperatures.iter().map(|t| t.case.as_str()).collect();
            println!(
                "{}: {} shapes, {} regions, {} supports, {} loads, {} temperatures in {} case(s), material {}",
                doc.name,
                doc.node_ids().len(),
                doc.regions.len(),
                doc.supports.len(),
                doc.loads.len(),
                doc.temperatures.len(),
                thermal_cases.len(),
                doc.material
            );
            for n in &doc.root {
                if let NodeKind::Mesh { open_edges, .. } = &n.kind {
                    if *open_edges > 0 {
                        eprintln!(
                            "warning: mesh {} has {open_edges} open edge{} — the voxel \
                             sign flood is less reliable",
                            n.id,
                            if *open_edges == 1 { "" } else { "s" }
                        );
                    }
                }
            }
            if problems.is_empty() {
                if args.iter().any(|a| a == "--overhang") {
                    let h = match opt(args, "--h") {
                        Some(s) => Some(
                            s.parse::<f64>()
                                .map_err(|_| format!("bad --h value: {s}"))?,
                        ),
                        None => None,
                    };
                    let deg = match opt(args, "--overhang-angle") {
                        Some(s) => s
                            .parse::<f64>()
                            .map_err(|_| format!("bad --overhang-angle value: {s}"))?,
                        None => fieldsmith_core::overhang::DEFAULT_OVERHANG_DEG,
                    };
                    let rep = fieldsmith_core::overhang::check_overhang(
                        &doc,
                        h,
                        fieldsmith_core::overhang::DEFAULT_BUILD_AXIS,
                        deg,
                    )?;
                    println!(
                        "overhang (> {:.1}° from +Z): {:.2} mm² of {:.2} mm² ({:.2} %, {} tris), max {:.1}°",
                        rep.threshold_deg,
                        rep.overhang_area_mm2,
                        rep.total_area_mm2,
                        rep.overhang_fraction * 100.0,
                        rep.overhang_tris,
                        rep.max_overhang_deg
                    );
                }
                println!("ok");
                for w in doc.material_warnings() {
                    println!("warning: {w}");
                }
                Ok(())
            } else {
                Err(problems.join("\n"))
            }
        }
        "print" => {
            print!("{}", fsm::print(&doc));
            Ok(())
        }
        "json" => {
            println!(
                "{}",
                serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?
            );
            Ok(())
        }
        "volume" => {
            let e = expr::compile_body(&doc);
            let b = expr::bounds(&e);
            if b.is_empty() {
                return Err("document has no solid".into());
            }
            let v = match opt(args, "--h") {
                Some(s) => volume::volume(
                    &e,
                    s.parse::<f64>()
                        .map_err(|_| format!("bad --h value: {s}"))?,
                ),
                None => volume::volume_auto(&e),
            };
            println!(
                "volume {:.3} mm³ ± {:.3} (grid {:.4} mm)",
                v.volume, v.error, v.spacing
            );
            Ok(())
        }
        "glsl" => {
            print!("{}", glsl::generate(&expr::compile_body(&doc)).source);
            Ok(())
        }
        "export" => export_cmd(&doc, args),
        "solve" => {
            // The declared-question modes (GOAL v0.4 section A): any ladder flag switches
            // the verb from "solve once" to "walk the schedule and answer".
            if opt(args, "--rungs").is_some()
                || opt(args, "--tolerance").is_some()
                || opt(args, "--budget").is_some()
            {
                return solve_ladder(&doc, args);
            }
            let res = if let Some(s) = opt(args, "--dofs") {
                Resolution::Dofs(
                    s.parse::<usize>()
                        .map_err(|_| format!("bad --dofs value: {s}"))?,
                )
            } else if let Some(s) = opt(args, "--h") {
                Resolution::Size(
                    s.parse::<f64>()
                        .map_err(|_| format!("bad --h value: {s}"))?,
                )
            } else {
                Resolution::Dofs(150_000)
            };
            let report = args.iter().any(|a| a == "--report");
            let verify = args.iter().any(|a| a == "--verify");
            let sensitivity_flag = args.iter().any(|a| a == "--sensitivity");
            let calibrate_flag = args.iter().any(|a| a == "--calibrate");
            let raw_header = std::fs::read_to_string(path)
                .ok()
                .and_then(|raw| fsm::parse_literate_header(&raw));
            for w in doc.material_warnings() {
                eprintln!("warning: {w}");
            }
            if calibrate_flag {
                use fieldsmith_core::calibrate::{calibrate_document, CalibrateSpec};
                let mut cal_spec = CalibrateSpec::default();
                match res {
                    Resolution::Dofs(n) => cal_spec.dofs = Some(n),
                    Resolution::Size(h) => cal_spec.h = Some(h),
                }
                let (rep, _post_doc) =
                    calibrate_document(&doc, &cal_spec, clock).map_err(|e| e.0)?;
                println!(
                    "## Bayesian MAP calibration — {} ({}, {} iters, {} solves, h = {:.2} mm, {:.0} ms)\n",
                    doc.name,
                    if rep.converged { "converged" } else { "max-iter" },
                    rep.iterations,
                    rep.solves_run,
                    rep.h,
                    rep.elapsed_ms
                );
                println!(
                    "MAP cost {:.4} → {:.4} (χ²_obs = {:.4}, χ²_prior = {:.4}, reduced χ² = {:.4})\n",
                    rep.initial_cost, rep.final_cost, rep.chi2_obs, rep.chi2_prior, rep.reduced_chi2
                );
                println!(
                    "| param | prior ± 1σ | posterior MAP ± 1σ | [p10, p90] | σ reduction | shift (σ₀) |"
                );
                println!("| :-- | --: | --: | --: | --: | --: |");
                for p in &rep.parameters {
                    let u = if p.unit.is_empty() {
                        String::new()
                    } else {
                        format!(" {}", p.unit)
                    };
                    println!(
                        "| `{}` | {:.5} ± {:.5}{} | {:.5} ± {:.5}{} | [{:.5}, {:.5}] | {:.1}% | {:+.2}σ |",
                        p.param,
                        p.prior_mean,
                        p.prior_sigma,
                        u,
                        p.posterior_mean,
                        p.posterior_sigma,
                        u,
                        p.posterior_p10,
                        p.posterior_p90,
                        p.sigma_reduction_pct,
                        p.shift_in_prior_sigmas
                    );
                }
                println!(
                    "\n| observation | metric | measured ± σ | prior pred | MAP pred | residual (z) |"
                );
                println!("| :-- | :-- | --: | --: | --: | --: |");
                for o in &rep.observations {
                    println!(
                        "| {} | `{}` | {:.4} ± {:.4} {} | {:.4} | {:.4} | {:+.2}σ |",
                        o.label,
                        o.metric,
                        o.measured,
                        o.obs_sigma,
                        o.unit,
                        o.prior_prediction,
                        o.posterior_prediction,
                        o.normalized_residual_z
                    );
                }
                if !rep.final_verification.outcomes.is_empty() {
                    println!(
                        "\n### posterior contracts ({}/{} passed)\n",
                        rep.final_verification.passed, rep.final_verification.total
                    );
                    for out in &rep.final_verification.outcomes {
                        println!(
                            "- [{}] {}: `{}` = {:.4} {} (target {})",
                            if out.passed { "PASS" } else { "FAIL" },
                            out.label,
                            out.metric,
                            out.value,
                            out.unit,
                            out.target
                        );
                    }
                    if verify && !rep.final_verification.all_passed {
                        return Err(format!(
                            "posterior contract verification failed ({} of {} failed)",
                            rep.final_verification.failed, rep.final_verification.total
                        ));
                    }
                }
                return Ok(());
            }
            if sensitivity_flag {
                let rep = compute_sensitivities(&doc, &[], res, clock).map_err(|e| e.0)?;
                println!(
                    "## parameter sensitivities — {} (h = {:.2} mm, {} elements, {:.2} g, {:.0} ms)\n",
                    doc.name, rep.h, rep.elements, rep.baseline_mass_g, rep.elapsed_ms
                );
                println!(
                    "| param | nominal | ∂m/∂p (g) | (p/m)∂m/∂p | case | ∂C/∂p (N·mm) | (p/C)∂C/∂p | ∂u_max/∂p (mm) | ∂σ_vM/∂p (MPa) |"
                );
                println!("| :-- | --: | --: | --: | :-- | --: | --: | --: | --: |");
                for ps in &rep.parameters {
                    if ps.cases.is_empty() {
                        println!(
                            "| `{}` | {:.4} | {:+.4} | {:+.3} | — | — | — | — | — |",
                            ps.param, ps.nominal, ps.d_mass_g, ps.rel_mass
                        );
                    } else {
                        for cs in &ps.cases {
                            println!(
                                "| `{}` | {:.4} | {:+.4} | {:+.3} | {} | {:+.4} | {:+.3} | {:+.5} | {:+.4} |",
                                ps.param,
                                ps.nominal,
                                ps.d_mass_g,
                                ps.rel_mass,
                                cs.case,
                                cs.d_compliance,
                                cs.rel_compliance,
                                cs.d_max_displacement,
                                cs.d_max_vm_elem
                            );
                        }
                    }
                }
                return Ok(());
            }
            if let Some(s) = opt(args, "--modes") {
                let count = s
                    .parse::<usize>()
                    .map_err(|_| format!("bad --modes value: {s}"))?;
                if doc.fill.is_some() {
                    return Err(
                        "modal runs the solid path — remove the fill statement to use --modes"
                            .into(),
                    );
                }
                return modal_cmd(&doc, &res, count, report);
            }
            if doc.fill.is_some() {
                return solve_graded(&doc, &res, report || verify, verify, raw_header.as_ref());
            }
            let a = analyse(&doc, res, clock).map_err(|e| e.0)?;
            let p = &a.provenance;
            if report || verify {
                println!("## solve report — {}\n", doc.name);
                println!(
                    "P2 tetrahedra, element size {:.2} mm, {:.0} elements, {} DOF. Mesh {:.0} ms, \
                     solve {:.0} ms, {} iterations{}. Peaks are element-centroid von Mises.",
                    p.element_size,
                    p.elements,
                    p.dofs,
                    p.mesh_ms,
                    p.solve_ms,
                    p.iterations,
                    if p.thermal_ms > 0.0 {
                        format!(", thermal {:.0} ms", p.thermal_ms)
                    } else {
                        String::new()
                    }
                );
                println!(
                    "| case | peak von Mises (MPa) | max deflection (mm) | peak layer peel (×) |\n\
                     | :-- | --: | --: | --: |"
                );
                for c in &a.cases {
                    println!(
                        "| {} | {:.2} | {:.4} | {:.2} |",
                        c.name, c.max_vm_elem, c.max_displacement, c.max_layer_peel
                    );
                }
                println!(
                    "build orientation ({:.0}°, {:.0}°): layer peel S_z {:.1} MPa, S_s {:.1} MPa; best build ({:.0}°, {:.0}°) → {:.2}×, worst ({:.0}°, {:.0}°) → {:.2}×",
                    a.build_angles[0],
                    a.build_angles[1],
                    a.yield_z,
                    a.shear_z,
                    a.best_build_angles[0],
                    a.best_build_angles[1],
                    a.min_peak_peel,
                    a.worst_build_angles[0],
                    a.worst_build_angles[1],
                    a.max_peak_peel
                );
                for c in &a.cases {
                    if let Some(r) = &c.conduction {
                        // A thermal case always carries a nodal temperature field (the
                        // conduction solution); guard anyway so a degenerate mesh, were
                        // one to reach here, cannot print inf.
                        match c.temperature.as_deref() {
                            Some(t) if !t.is_empty() => {
                                let lo = t.iter().cloned().fold(f64::INFINITY, f64::min);
                                let hi = t.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
                                println!(
                                    "thermal case '{}': conduction {} iterations, nodal range {:.1}–{:.1} °C",
                                    c.name, r.iterations, lo, hi
                                );
                            }
                            _ => {
                                println!(
                                    "thermal case '{}': conduction {} iterations",
                                    c.name, r.iterations
                                );
                            }
                        }
                    }
                }
                if let Some(m) = &a.modes {
                    println!("\n## modes (solve modes={})\n", m.frequencies.len());
                    println!("| mode | frequency (Hz) |\n| :-- | --: |");
                    for (mi, &f) in m.frequencies.iter().enumerate() {
                        println!("| {} | {:.2} |", mi + 1, f);
                    }
                }
                print_load_table(&a.cases);
                print_contact_table(&a.cases);
                print_material_table(&a.cases);
                print_hertz_table(&a.cases);
                print_system_summary(&a.system, true);
                print_channel_summary(&a.channel, true);
                print_machine_summary(&a.machine);
                if let Some(hdr) = raw_header.as_ref() {
                    print_literate_verification(&doc, hdr, &a, None, verify)?;
                } else if !doc.asserts.is_empty() {
                    let synth = fsm::LiterateHeader {
                        id: doc.name.clone(),
                        asserts: doc.asserts.clone(),
                        ..Default::default()
                    };
                    print_literate_verification(&doc, &synth, &a, None, verify)?;
                } else if verify {
                    return Err(format!("{path}: no `assert` statements or `# === FIELDSMITH LITERATE CASE ===` header found for --verify"));
                }
            } else {
                println!(
                    "{}: {} elements (P2), {} DOF, element size {:.2} mm",
                    doc.name, p.elements, p.dofs, p.element_size
                );
                println!(
                    "mesh {:.0} ms, solve {:.0} ms, {} iterations, min dihedral {:.1}°{}",
                    p.mesh_ms,
                    p.solve_ms,
                    p.iterations,
                    p.quality.min_dihedral_deg,
                    if p.thermal_ms > 0.0 {
                        format!(", thermal {:.0} ms", p.thermal_ms)
                    } else {
                        String::new()
                    }
                );
                for c in &a.cases {
                    println!(
                        "{}: peak von Mises {:.2} MPa (element centroids; nodal {:.2}), max deflection {:.4} mm, peak layer peel {:.2}×{}",
                        c.name,
                        c.max_vm_elem,
                        c.max_von_mises,
                        c.max_displacement,
                        c.max_layer_peel,
                        c.conduction
                            .as_ref()
                            .map(|r| format!(", conduction {} iterations", r.iterations))
                            .unwrap_or_default()
                    );
                }
                println!(
                    "build ({:.0}°, {:.0}°): best orientation ({:.0}°, {:.0}°) → {:.2}× peel (worst ({:.0}°, {:.0}°) → {:.2}×)",
                    a.build_angles[0],
                    a.build_angles[1],
                    a.best_build_angles[0],
                    a.best_build_angles[1],
                    a.min_peak_peel,
                    a.worst_build_angles[0],
                    a.worst_build_angles[1],
                    a.max_peak_peel
                );
                if let Some(m) = &a.modes {
                    for (mi, &f) in m.frequencies.iter().enumerate() {
                        println!("mode {}: {:.2} Hz", mi + 1, f);
                    }
                }
                print_system_summary(&a.system, false);
                print_channel_summary(&a.channel, false);
            }
            Ok(())
        }
        "machine" => {
            let mspec = doc
                .machine_block
                .as_ref()
                .ok_or("this document has no `machine` block (add `machine preset=duet_home_made gcode=\"path\"`)")?;
            let mut spec = mspec.clone();
            if let Some(g) = opt(args, "--gcode") {
                spec.gcode_path = Some(g);
                spec.gcode_text = None;
            }
            let r = fieldsmith_core::machine_bridge::solve_machine(&spec)?;
            println!(
                "Machine Twin: {} ({}×{} compliance grid)",
                spec.preset, r.compliance_map.nx, r.compliance_map.ny
            );
            println!(
                "  tool-point compliance: {:.3}–{:.3} µm/N (center weakest)",
                r.compliance_map.min, r.compliance_map.max
            );
            for m in &r.modes {
                println!("  mode: {} {:.0} Hz ({})", m.name, m.freq_hz, m.basis);
            }
            println!(
                "  deflection: uncompensated RMS {:.1} µm (max {:.1}) → compensated RMS {:.1} µm (max {:.1}), {:.0}% reduction over {} cutting points",
                r.stats.uncomp_rms_um, r.stats.uncomp_max_um, r.stats.comp_rms_um, r.stats.comp_max_um,
                r.stats.improvement_pct, r.stats.n_cutting
            );
            println!(
                "  engagement: {:.0} RPM ({:.0} Hz tooth-passing), mean open WOC {:.1}%, slot-ramp moves {}, chatter-hazard moves {} (peak {:.2}×, open-stepover peak {:.2}×)",
                r.engagement.spindle_rpm,
                r.engagement.tooth_passing_hz,
                r.engagement.mean_open_woc_pct,
                r.engagement.slot_ramp_moves,
                r.engagement.chatter_hazard_moves,
                r.engagement.max_chatter_risk,
                r.engagement.max_open_step_chatter_risk
            );
            println!(
                "  surface finish: climb {:.0}% ({:.0} mm) vs conventional {:.0}% ({:.0} mm), zig-zag nod risk: {}",
                r.engagement.climb_frac_pct,
                r.engagement.climb_cutting_mm,
                r.engagement.conventional_frac_pct,
                r.engagement.conventional_cutting_mm,
                if r.engagement.bidirectional_nod_risk { "YES" } else { "no" }
            );
            println!(
                "  loops: precomp [{}] thermal [{}] capacitance [{}]; residual floor ~{:.1} µm + backlash",
                r.loops.precomp, r.loops.thermal, r.loops.capacitance, r.residual_floor_um
            );
            if let Some(out) = opt(args, "--out") {
                std::fs::write(&out, &r.compensated_gcode)
                    .map_err(|e| format!("cannot write '{out}': {e}"))?;
                println!("  pre-compensated G-code written: {out}");
            }
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}

/// `import`: read a GLB / STL / OBJ, voxelise it into the mesh registry, and write a fresh
/// document (one mesh node per scene part) plus its `.fsmz` sidecar. The document is the
/// bare import — regions, selectors and extends are authored in the `.fsm` by hand or in
/// the app.
fn import_cmd(src: &str, args: &[String]) -> Result<(), String> {
    let path = std::path::Path::new(src);
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    if !matches!(ext.as_str(), "glb" | "stl" | "obj" | "3mf" | "step" | "stp") {
        return Err(format!(
            "import: source must be .glb, .stl, .obj, .3mf, .step or .stp, got .{ext}"
        ));
    }
    // .stp is an alias; the core kind is "step"
    let kind = if ext == "stp" { "step" } else { ext.as_str() };
    let units = opt(args, "--units");
    let up = opt(args, "--up");
    let voxel = match opt(args, "--voxel") {
        Some(s) => Some(
            s.parse::<f64>()
                .map_err(|_| format!("bad --voxel value: {s}"))?,
        ),
        None => None,
    };
    let step_chord = match opt(args, "--step-chord") {
        Some(s) => Some(
            s.parse::<f64>()
                .map_err(|_| format!("bad --step-chord value: {s}"))?,
        ),
        None => None,
    };
    if let Some(s) = &units {
        if !matches!(s.as_str(), "mm" | "cm" | "m" | "in") {
            return Err(format!("bad --units value: {s} (mm | cm | m | in)"));
        }
    }
    if let Some(s) = &up {
        if !matches!(s.as_str(), "y" | "z") {
            return Err(format!("bad --up value: {s} (y | z)"));
        }
    }
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or_else(|| format!("import: {src} has no file name"))?
        .to_string();
    let file_name = path
        .file_name()
        .and_then(|f| f.to_str())
        .unwrap_or(src)
        .to_string();

    let bytes = std::fs::read(src).map_err(|e| format!("{src}: {e}"))?;
    let opts = ImportOpts {
        units: units.as_deref(),
        up: up.as_deref(),
        voxel,
        src: &file_name,
        taken: &[],
        step_chord,
    };
    let out = import_mesh(kind, &bytes, &opts)?;

    let doc = Document {
        name: stem,
        root: out.nodes,
        ..Default::default()
    };

    let out_path = opt(args, "--out").unwrap_or_else(|| format!("{name}.fsm", name = doc.name));
    let zip_path = std::path::Path::new(&out_path).with_extension("fsmz");
    std::fs::write(&out_path, fsm::print(&doc)).map_err(|e| format!("{out_path}: {e}"))?;
    let zip = fsmz::save(&doc)?;
    std::fs::write(&zip_path, &zip).map_err(|e| format!("{}: {e}", zip_path.display()))?;

    println!(
        "imported {src}: {} part(s) in {} ms",
        out.parts.len(),
        out.ms
    );
    for p in &out.parts {
        println!(
            "  {}: {} triangles, {} welded verts, {} patches, {} open edges",
            p.id, p.tris, p.verts, p.patches, p.open_edges
        );
        println!(
            "    bbox {} mm, voxel {} mm, grid {} cells, {} ms, hash {}",
            p.bbox.map(|v| v.to_string()).join(" "),
            p.voxel,
            p.cells,
            p.ms,
            p.hash
        );
        if let Some(s) = &p.step {
            match s.volume {
                Some(v) => println!("    STEP: {} b-rep faces, flux volume {v:.3}", s.faces),
                None => println!("    STEP: {} b-rep faces, flux volume unavailable", s.faces),
            }
        }
    }
    if let Some(s) = &out.step {
        println!(
            "    STEP file: unit {}, chord {:.6} mm, {} solid(s), parse {} ms, tessellate {} ms",
            s.length_unit, s.chord, s.solids, s.parse_ms, s.tess_ms
        );
        for r in &s.refusals {
            println!("    STEP refusal: {r}");
        }
    }
    println!(
        "wrote {out_path} and {} ({:.1} MiB of grids) — geometry verbs need the sidecar beside the .fsm",
        zip_path.display(),
        zip.len() as f64 / (1 << 20) as f64
    );
    Ok(())
}

/// `export`: the part as a triangle mesh for printing. Fill documents export the graded
/// part (the fill is part of the design); `--solid` exports the body alone. The reported
/// volume comes from the same field the mesh was extracted from, so Δ is the mesher's
/// representation error, not a modelling difference.
fn export_cmd(doc: &Document, args: &[String]) -> Result<(), String> {
    let stl = opt(args, "--stl");
    let threemf = opt(args, "--3mf");
    if stl.is_none() && threemf.is_none() {
        return Err("export: give --stl PATH and/or --3mf PATH".into());
    }
    let h = match opt(args, "--h") {
        Some(s) => s
            .parse::<f64>()
            .map_err(|_| format!("bad --h value: {s}"))?,
        None => 0.25,
    };
    if !h.is_finite() || h <= 0.0 {
        return Err("bad --h value: must be positive and finite".into());
    }
    let solid_only = args.iter().any(|a| a == "--solid");
    let adaptive = args.iter().any(|a| a == "--adaptive");
    let slices = args.iter().any(|a| a == "--slices");
    let t_all = clock();

    if slices {
        let Some(mf_path) = threemf.as_deref() else {
            return Err("export --slices: give --3mf PATH".into());
        };
        if stl.is_some() {
            return Err("export --slices: STL cannot carry 2D slice stacks; use --3mf PATH".into());
        }
        let layer_h = match opt(args, "--layer-h") {
            Some(s) => s
                .parse::<f64>()
                .map_err(|_| format!("bad --layer-h value: {s}"))?,
            None => 1.0,
        };
        let ex = fieldsmith_api::export::export_slices(
            doc,
            &fieldsmith_api::export::ExportSlicesOpts {
                h,
                layer_h,
                solid_only,
                mf: true,
            },
            clock,
        )?;
        if let Some(g) = &ex.graded {
            println!(
                "{}: graded fill (mass {:.2} g of {:.2} g solid) built in {:.1} s",
                doc.name,
                g.mass_g,
                g.solid_mass_g,
                g.ms / 1000.0
            );
        }
        println!(
            "slices {} layers, {} closed polygons, {} open chains at layer_h={} mm, h={} mm ({:.2} s)",
            ex.layers,
            ex.polygons,
            ex.open_chains,
            ex.layer_h,
            ex.h,
            ex.slice_ms / 1000.0
        );
        println!(
            "field volume {:.1} ± {:.1} mm³, slice stack volume {:.1} mm³, Δ {:+.3} % (field ref {:.1} s)",
            ex.reference.volume,
            ex.reference.error,
            ex.stack_volume,
            ex.delta_percent,
            ex.ref_ms / 1000.0
        );
        if let Some(bytes) = ex.mf {
            let t0 = clock();
            std::fs::write(mf_path, &bytes).map_err(|x| format!("{mf_path}: {x}"))?;
            println!(
                "wrote 3MF slice stack {mf_path} ({:.2} MiB, {:.2} s)",
                bytes.len() as f64 / (1 << 20) as f64,
                (clock() - t0) / 1000.0
            );
        }
        println!(
            "export total {:.2} s (layer_h {layer_h:.3} mm, h {h:.3} mm)",
            (clock() - t_all) / 1000.0
        );
        return Ok(());
    }

    // The export core lives in fieldsmith-api (the MCP tool and the worker host run the
    // same path); this verb keeps the prose and the file writes.
    let ex = fieldsmith_api::export::export(
        doc,
        &fieldsmith_api::export::ExportOpts {
            h,
            adaptive,
            solid_only,
            stl: stl.is_some(),
            mf: threemf.is_some(),
        },
        clock,
    )?;

    if let Some(g) = &ex.graded {
        println!(
            "{}: graded fill (mass {:.2} g of {:.2} g solid) built in {:.1} s",
            doc.name,
            g.mass_g,
            g.solid_mass_g,
            g.ms / 1000.0
        );
    }
    println!(
        "mesh {} verts, {} tris at h={} mm ({}, mesh {:.2} s, defect scan {:.2} s)",
        ex.verts,
        ex.tris,
        ex.h,
        if ex.adaptive {
            "adaptive dc"
        } else {
            "uniform dc"
        },
        ex.mesh_ms / 1000.0,
        ex.scan_ms / 1000.0
    );
    println!(
        "field volume {:.1} ± {:.1} mm³, mesh volume {:.1} mm³, Δ {:+.3} % (field ref {:.1} s)",
        ex.reference.volume,
        ex.reference.error,
        ex.mesh_volume,
        ex.delta_percent,
        ex.ref_ms / 1000.0
    );
    if ex.defects.none() {
        println!(
            "defects: none (closed, 2-manifold, consistently oriented, self-intersection-free)"
        );
    } else {
        println!(
            "defects: {} open edges, {} non-manifold, {} orientation, {} degenerate, {} self-intersections",
            ex.defects.open_edges,
            ex.defects.non_manifold_edges,
            ex.defects.orientation_defects,
            ex.defects.degenerate_triangles,
            ex.defects.self_intersections
        );
    }
    println!(
        "overhang (> {:.1}° from +Z): {:.2} mm² of {:.2} mm² ({:.2} %, {} tris), max {:.1}°",
        ex.overhang.threshold_deg,
        ex.overhang.overhang_area_mm2,
        ex.overhang.total_area_mm2,
        ex.overhang.overhang_fraction * 100.0,
        ex.overhang.overhang_tris,
        ex.overhang.max_overhang_deg
    );
    for p in &ex.parts {
        println!(
            "  volume {}: {} verts, {} tris, material {}, field volume {:.1} ± {:.1} mm³ ({:.2} s)",
            p.id,
            p.verts,
            p.tris,
            p.material,
            p.volume.volume,
            p.volume.error,
            p.ms / 1000.0
        );
    }
    for (path, bytes, what) in [
        stl.as_deref()
            .zip(ex.stl)
            .map(|(p, b)| (p, b, "binary STL")),
        threemf.as_deref().zip(ex.mf).map(|(p, b)| (p, b, "3MF")),
    ]
    .into_iter()
    .flatten()
    {
        let t0 = clock();
        std::fs::write(path, &bytes).map_err(|x| format!("{path}: {x}"))?;
        println!(
            "wrote {what} {path} ({:.1} MiB, {:.2} s)",
            bytes.len() as f64 / (1 << 20) as f64,
            (clock() - t0) / 1000.0
        );
    }
    println!(
        "export total {:.2} s (h {h:.3} mm)",
        (clock() - t_all) / 1000.0
    );
    Ok(())
}

/// Class counts and the achieved design-density range of the graded result (min-wall
/// clamps included; the per-element values behind `rho_elem` are material fractions now).
fn graded_shape(g: &fieldsmith_core::fill::Graded) -> ([usize; 3], (f64, f64)) {
    let counts = g.class.iter().fold([0usize; 3], |mut m, &k| {
        m[k as usize] += 1;
        m
    });
    (counts, (g.rho_design[0], g.rho_design[1]))
}

fn print_case_table(cases: &[CaseResult], caption: &str) {
    println!(
        "| {caption} case | peak von Mises (MPa) | max deflection (mm) | peak layer peel (×) |"
    );
    println!("| :-- | --: | --: | --: |");
    for c in cases {
        println!(
            "| {} | {:.2} | {:.4} | {:.2} |",
            c.name, c.max_vm_elem, c.max_displacement, c.max_layer_peel
        );
    }
}

fn print_case_lines(cases: &[CaseResult], tag: &str) {
    for c in cases {
        println!(
            "{tag} {}: peak von Mises {:.2} MPa (element centroids; nodal {:.2}), max deflection {:.4} mm, peak layer peel {:.2}×",
            c.name, c.max_vm_elem, c.max_von_mises, c.max_displacement, c.max_layer_peel
        );
    }
}

/// Per-load provenance for `solve --report`: what each labelled load applied, on how
/// many boundary facets, with its resultant and moment about the document origin.
/// Distributed (`fn=`) loads also report the unscaled density resultant, the factor the
/// `total=` rescale applied (1 when absent), and the face-frame fit numbers.
fn print_load_table(cases: &[CaseResult]) {
    if !cases.iter().any(|c| !c.load_reports.is_empty()) {
        return;
    }
    println!(
        "\n| load | region | facets | resultant (N) | moment about origin (N·mm) | applied as |\n\
         | :-- | :-- | --: | :-- | :-- | :-- |"
    );
    for c in cases {
        for r in &c.load_reports {
            let vec = |v: &[f64; 3]| format!("({:.2}, {:.2}, {:.2})", v[0], v[1], v[2]);
            let applied = match (r.fit_rms, r.fit_extent) {
                (Some(rms), Some(ext)) => format!(
                    "{:.2} N along the fn's direction, ×{:.3} to apply (fit RMS {:.3} mm over a {:.1} mm extent)",
                    r.unscaled, r.scale, rms, ext
                ),
                _ => format!("{:.4}× setpoint", r.scale),
            };
            println!(
                "| {} | {} | {} | {} | {} | {} |",
                r.id,
                r.region,
                r.facets,
                vec(&r.resultant),
                vec(&r.moment),
                applied
            );
        }
    }
}

/// Per-contact provenance for `solve --report`: unilateral Signorini bearing force, peak
/// normal pressure, active contact area fraction, heel liftoff, and SSN active-set count.
fn print_contact_table(cases: &[CaseResult]) {
    if !cases.iter().any(|c| !c.contact_reports.is_empty()) {
        return;
    }
    println!(
        "\n| case | contact | region | peak p_n (MPa) | bearing force (N) | active area (mm²) | area ratio | max liftoff (mm) | SSN iters |\n\
         | :-- | :-- | :-- | --: | --: | --: | --: | --: | --: |"
    );
    for c in cases {
        for r in &c.contact_reports {
            println!(
                "| {} | {} | {} | {:.2} | {:.1} | {:.2} / {:.2} | {:.1}% | {:.4} | {} |",
                c.name,
                r.id,
                r.region,
                r.max_contact_pressure_mpa,
                r.contact_force_n,
                r.active_area_mm2,
                r.total_area_mm2,
                100.0 * r.contact_area_ratio,
                r.max_liftoff_mm,
                r.active_set_iters
            );
        }
    }
}

fn print_material_table(cases: &[CaseResult]) {
    if !cases.iter().any(|c| !c.material_summaries.is_empty()) {
        return;
    }
    println!(
        "\n| case | material | E (GPa) | yield (MPa) | vol (mm³) | mass (g) | max |u_z| (mm) | peak vm (MPa) | elastic SF |\n\
         | :-- | :-- | --: | --: | --: | --: | --: | --: | --: |"
    );
    for c in cases {
        for m in &c.material_summaries {
            println!(
                "| {} | {} (`{}`) | {:.1} | {:.1} | {:.1} | {:.3} | {:.4} | {:.2} | {:.2}× |",
                c.name,
                m.material_name,
                m.material_id,
                m.e_mpa / 1000.0,
                m.yield_mpa,
                m.volume_mm3,
                m.mass_g,
                m.max_uz,
                m.max_vm_elem,
                m.safety_factor
            );
        }
    }
}

fn print_hertz_table(cases: &[CaseResult]) {
    if !cases.iter().any(|c| !c.hertz_reports.is_empty()) {
        return;
    }
    println!(
        "\n| case | hertz | target | E* (MPa) | p0 (MPa) | p0 wedged (MPa) | yield (MPa) | yield SF | brinell SF (1.6·σ_y) | verdict |\n\
         | :-- | :-- | :-- | --: | --: | --: | --: | --: | --: | :-- |"
    );
    for c in cases {
        for h in &c.hertz_reports {
            println!(
                "| {} | `{}` ({}) | `{}` | {:.0} | {:.1} | {:.1} | {:.1} | {:.2}× | {:.2}× | {} |",
                c.name,
                h.id,
                h.mode,
                h.target_material_id,
                h.e_star_mpa,
                h.p0_mpa,
                h.p0_wedge_mpa,
                h.target_yield_mpa,
                h.yield_sf,
                h.brinell_sf,
                if h.brinells {
                    "BRINELLS (p0_wedge > σ_y)"
                } else {
                    "ELASTIC"
                }
            );
        }
    }
}

fn print_system_summary(
    sys: &Option<fieldsmith_core::declarative_system::DeclarativeSystemVisual>,
    report: bool,
) {
    let Some(vis) = sys else {
        return;
    };
    if report {
        println!("\n## system ({}-axis, {} stations)\n", vis.axis, vis.nodes);
        if !vis.sections.is_empty() {
            println!("| section | prop | mode | shape | unit | entry | exit | mean | min..max |");
            println!("| :-- | :-- | :-- | :-- | :-- | --: | --: | --: | :-- |");
            for s in &vis.sections {
                println!(
                    "| `{}` | `{}` | `{}` | {} | {} | {:.4} | {:.4} | {:.4} | {:.4}..{:.4} |",
                    s.name,
                    s.prop,
                    s.mode,
                    s.shape.as_deref().unwrap_or("(all)"),
                    s.unit,
                    s.entry,
                    s.exit,
                    s.mean,
                    s.min,
                    s.max
                );
            }
        }
        if !vis.objectives.is_empty() {
            println!("\n| objective | value | unit |");
            println!("| :-- | --: | :-- |");
            for o in &vis.objectives {
                println!("| `{}` | {:.4} | {} |", o.name, o.value, o.unit);
            }
        }
    } else {
        let obj_str: Vec<String> = vis
            .objectives
            .iter()
            .map(|o| {
                if o.unit.is_empty() {
                    format!("{} {:.4}", o.name, o.value)
                } else {
                    format!("{} {:.4} {}", o.name, o.value, o.unit)
                }
            })
            .collect();
        println!(
            "system ({}-axis, {} stations, {} sections): {}",
            vis.axis,
            vis.nodes,
            vis.sections.len(),
            if obj_str.is_empty() {
                "converged".to_string()
            } else {
                obj_str.join(", ")
            }
        );
    }
}

fn print_machine_summary(machine: &Option<fieldsmith_core::machine_bridge::CompensationResult>) {
    let Some(r) = machine.as_ref() else {
        return;
    };
    println!(
        "\n## machine twin ({}×{} compliance grid, {:.0}×{:.0} mm envelope)\n",
        r.compliance_map.nx,
        r.compliance_map.ny,
        r.compliance_map.envelope_mm[0],
        r.compliance_map.envelope_mm[1]
    );
    println!(
        "- tool-point Z compliance: {:.3}–{:.3} µm/N; deflection RMS {:.1} µm → {:.1} µm ({:.0}% reduction over {} cutting moves)",
        r.compliance_map.min,
        r.compliance_map.max,
        r.stats.uncomp_rms_um,
        r.stats.comp_rms_um,
        r.stats.improvement_pct,
        r.stats.n_cutting
    );
    println!(
        "- engagement & chatter: {:.0} RPM ({:.0} Hz tooth-passing), mean open stepover {:.1}% WOC, slot+ramp moves {}, chatter-hazard moves {} (peak {:.2}×, open-stepover peak {:.2}×)",
        r.engagement.spindle_rpm,
        r.engagement.tooth_passing_hz,
        r.engagement.mean_open_woc_pct,
        r.engagement.slot_ramp_moves,
        r.engagement.chatter_hazard_moves,
        r.engagement.max_chatter_risk,
        r.engagement.max_open_step_chatter_risk
    );
    println!(
        "- climb vs conventional finish: {:.0}% climb ({:.0} mm) / {:.0}% conventional ({:.0} mm), zig-zag spindle-nod risk: {}",
        r.engagement.climb_frac_pct,
        r.engagement.climb_cutting_mm,
        r.engagement.conventional_frac_pct,
        r.engagement.conventional_cutting_mm,
        if r.engagement.bidirectional_nod_risk { "YES" } else { "no" }
    );
    println!("- diagnostic: {}", r.engagement.mitigation_summary);
}

fn print_channel_summary(
    channel: &Option<fieldsmith_core::channel::CoupledChannelResult>,
    report: bool,
) {
    let Some(ch) = channel.as_ref() else {
        return;
    };
    let rep = &ch.profile;
    if report {
        println!(
            "\n## coupled 1d↔3d channel ({}-axis, `{}`, region `{}`, {} stations)\n",
            rep.axis.as_str(),
            rep.passage_mode.as_str(),
            ch.region,
            rep.stations.len()
        );
        println!(
            "- status: {} in {} iter(s) (max ΔT_wall {:.4} °C vs tol {:.3} °C; compliance feedback: {})",
            if ch.converged { "CONVERGED" } else { "UNCONVERGED" },
            ch.iterations,
            ch.final_wall_residual_c,
            ch.tol_c,
            if ch.compliance_feedback {
                format!("active, max |δ_n| {:.2} µm", ch.max_clearance_change_um)
            } else {
                "off".to_string()
            }
        );
        println!(
            "- energy closure: Q_1D {:.2} W vs Q_3D {:.2} W (|ΔQ|/Q = {:.3}%); T_b,out {:.2} °C, T_wall {:.2}..{:.2} °C, Δp {:.3} kPa (mean ⌀_h {:.2} mm)",
            ch.q_1d_w,
            ch.q_3d_w,
            100.0 * ch.energy_balance_rel_err,
            rep.outlet_temp_c,
            rep.stations
                .iter()
                .map(|s| s.wall_temp_c)
                .fold(f64::INFINITY, f64::min),
            ch.converged_wall_max_c,
            rep.viscous_pressure_drop_mpa * 1e3,
            rep.mean_hydraulic_diameter_mm
        );
        if let (Some(rho), Some(perm), Some(awet)) = (
            rep.mean_fill_rho,
            rep.mean_permeability_mm2,
            rep.mean_wetted_area_per_mm,
        ) {
            println!(
                "- porous TPMS core: mean ρ_fill {:.3} (φ {:.3}), K {:.5} mm², a_wet {:.4} 1/mm, A_core {:.1}..{:.1} mm²",
                rho,
                1.0 - rho,
                perm,
                awet,
                rep.min_area_mm2,
                rep.max_area_mm2
            );
        }
        if !ch.residual_history.is_empty() {
            println!(
                "\n| iter | max |ΔT_wall| (°C) | RMS ΔT_wall (°C) | Aitken ω | Q_1D (W) | Q_3D (W) | T_b,out (°C) | Δp (kPa) |"
            );
            println!("| --: | --: | --: | --: | --: | --: | --: | --: |");
            for it in &ch.residual_history {
                println!(
                    "| {} | {:.4} | {:.4} | {:.3} | {:.2} | {:.2} | {:.2} | {:.3} |",
                    it.iter,
                    it.max_wall_delta_c,
                    it.rms_wall_delta_c,
                    it.aitken_omega,
                    it.q_1d_w,
                    it.q_3d_w,
                    it.outlet_temp_c,
                    it.pressure_drop_kpa
                );
            }
        }
    } else {
        println!(
            "channel ({}-axis {}, `{}`): {} in {} iters (ΔT_w {:.4} °C), Q_1D {:.1} W vs Q_3D {:.1} W ({:.2}%), Δp {:.3} kPa, T_out {:.2} °C",
            rep.axis.as_str(),
            rep.passage_mode.as_str(),
            ch.region,
            if ch.converged { "converged" } else { "one-shot" },
            ch.iterations,
            ch.final_wall_residual_c,
            ch.q_1d_w,
            ch.q_3d_w,
            100.0 * ch.energy_balance_rel_err,
            rep.viscous_pressure_drop_mpa * 1e3,
            rep.outlet_temp_c
        );
    }
}

fn print_literate_verification(
    doc: &Document,
    hdr: &fsm::LiterateHeader,
    a: &fieldsmith_core::Analysis,
    g: Option<&fieldsmith_core::fill::Graded>,
    verify: bool,
) -> Result<(), String> {
    if !hdr.checks.is_empty() {
        println!("\n## analytic verification — {} ({})\n", hdr.id, hdr.title);
        println!(
            "| quantity | governing formula | analytic target | reference FEA | error | tolerance |"
        );
        println!("| :-- | :-- | :-- | :-- | :-- | :-- |");
        for chk in &hdr.checks {
            println!(
                "| {} | `{}` | {} | {} | {} | {} |",
                chk.quantity,
                chk.formula,
                chk.analytic_ref,
                chk.measured_fea,
                chk.rel_error,
                chk.tolerance
            );
        }
    }
    if !hdr.asserts.is_empty() {
        println!("\n## live @assert contracts — {}\n", hdr.id);
        println!("| assertion | metric | target | live FEA | error / margin | tol | status |");
        println!("| :-- | :-- | --: | --: | --: | --: | :-- |");
        let sys_doc = if fieldsmith_core::uq::has_quantile_asserts(&hdr.asserts) {
            fieldsmith_core::declarative_system::resolve_system_doc(doc).map_err(|e| e.0)?
        } else {
            std::borrow::Cow::Borrowed(doc)
        };
        let (vrep, _) = fieldsmith_core::contracts::evaluate_contracts_with_uq(
            doc,
            sys_doc.as_ref(),
            &hdr.asserts,
            a,
            g,
            clock,
        )?;
        for out in &vrep.outcomes {
            let status = if out.passed { "PASS" } else { "FAIL" };
            let unit_sfx = if out.unit.is_empty() {
                String::new()
            } else {
                format!(" {}", out.unit)
            };
            println!(
                "| {} | `{}` | {}{} | {:.4}{} | {} | {} | {} |",
                out.label,
                out.metric,
                out.target,
                unit_sfx,
                out.value,
                unit_sfx,
                out.error_or_margin,
                if out.tolerance.is_empty() {
                    "—"
                } else {
                    &out.tolerance
                },
                status
            );
        }
        if verify && !vrep.all_passed {
            return Err(format!(
                "{}: {} of {} live @assert contract(s) failed",
                hdr.id, vrep.failed, vrep.total
            ));
        }
    } else if verify && hdr.checks.is_empty() {
        return Err(format!(
            "{}: --verify requested but document has no @assert or @check contracts",
            hdr.id
        ));
    }
    Ok(())
}

/// `solve --modes <n>`: the first n natural frequencies (M8), modal-only — loads are
/// ignored (frequencies need the part held, not pushed; the supports still apply), and a
/// fill document is refused (the modal path meshes the solid reference at one modulus).
/// Two rungs, the requested resolution and one coarser, so the change column shows how
/// far each frequency has settled with refinement.
fn modal_cmd(doc: &Document, res: &Resolution, count: usize, report: bool) -> Result<(), String> {
    let coarse = match *res {
        Resolution::Size(h) => Resolution::Size(h * 2.0),
        Resolution::Dofs(n) => Resolution::Dofs((n / 2).max(1)),
    };
    if !doc.loads.is_empty() {
        println!("loads ignored: a modal run needs the part held, not pushed");
    }
    let mut runs: Vec<ModalRun> = Vec::new();
    for r in [coarse, *res] {
        runs.push(analyse_modes(doc, r, clock, count).map_err(|e| e.0)?);
    }
    for (i, run) in runs.iter().enumerate() {
        let p = &run.provenance;
        let label = if i == 0 {
            "coarse rung"
        } else {
            "requested rung"
        };
        if report {
            println!("## mode report — {} ({label})\n", doc.name);
            println!(
                "P2 tetrahedra, element size {:.2} mm, {:.0} elements, {} DOF. Mesh {:.0} ms, \
                 eigen solve {:.0} ms.",
                p.element_size, p.elements, p.dofs, p.mesh_ms, run.modal.solve_ms
            );
            println!("| mode | frequency (Hz) |");
            println!("| :-- | --: |");
        } else {
            println!(
                "{label}: element size {:.2} mm ({:.0} elements, {} DOF; mesh {:.0} ms, eigen {:.0} ms)",
                p.element_size, p.elements, p.dofs, p.mesh_ms, run.modal.solve_ms
            );
        }
        for (m, &f) in run.modal.frequencies.iter().enumerate() {
            let change = if i > 0 {
                let prev = &runs[i - 1].modal.frequencies;
                prev.get(m).map(|p0| 100.0 * (f - p0) / p0)
            } else {
                None
            };
            match (report, change) {
                (true, _) => println!("| {} | {:.2} |", m + 1, f),
                (false, Some(c)) => {
                    println!(
                        "mode {}: {:.2} Hz ({:+.1} % from the coarser mesh)",
                        m + 1,
                        f,
                        c
                    )
                }
                (false, None) => println!("mode {}: {:.2} Hz", m + 1, f),
            }
        }
    }
    Ok(())
}

/// `solve` on a document with a fill statement: the solid reference solve first, then the
/// graded re-solve with mass and class summary.
fn solve_graded(
    doc: &Document,
    res: &Resolution,
    report: bool,
    verify: bool,
    raw_header: Option<&fsm::LiterateHeader>,
) -> Result<(), String> {
    let (a, g) = graded(doc, *res, clock).map_err(|e| e.0)?;
    let p = &a.provenance;
    let fill = &g.spec;
    let (counts, rho) = graded_shape(&g);
    let n = (counts[0] + counts[1] + counts[2]) as f64;
    let lighter = if g.solid_mass_g > 0.0 {
        (1.0 - g.mass_g / g.solid_mass_g) * 100.0
    } else {
        0.0
    };
    if report {
        println!("## solve report — {} (solid reference)\n", doc.name);
        println!(
            "P2 tetrahedra, element size {:.2} mm, {:.0} elements, {} DOF. Mesh {:.0} ms, solve {:.0} ms, {} iterations. Peaks are element-centroid von Mises.",
            p.element_size, p.elements, p.dofs, p.mesh_ms, p.solve_ms, p.iterations
        );
        print_case_table(&a.cases, "solid");
        print_load_table(&a.cases);
        println!(
            "\n## fill — {:?} {:?}, cell {} mm, skin {} mm, ρ {:.2}..{:.2}, curve {}, min wall {} mm\n",
            fill.family, fill.mode, fill.cell, fill.skin, fill.rho_min, fill.rho_max, fill.curve, fill.min_wall
        );
        println!(
            "mass {:.2} g vs {:.2} g solid ({:.0}% lighter); lattice {:.0}% of elements, skin/solid {:.0}%, void {:.0}%.",
            g.mass_g,
            g.solid_mass_g,
            lighter,
            100.0 * counts[1] as f64 / n,
            100.0 * counts[0] as f64 / n,
            100.0 * counts[2] as f64 / n
        );
        if counts[1] == 0 {
            println!("no lattice elements in the graded part");
        } else {
            println!(
                "achieved design lattice ρ {:.2}..{:.2}; grade σ_ref {:.2} MPa",
                rho.0, rho.1, g.sigma_ref
            );
        }
        println!(
            "grade {:.0} ms, graded re-solve {:.0} ms",
            g.fill_ms, g.solve_ms
        );
        println!();
        let all_graded: Vec<CaseResult> = g
            .cases
            .iter()
            .chain(g.thermal_cases.iter())
            .cloned()
            .collect();
        print_case_table(&all_graded, "graded");
        if let Some(ref hx) = g.hx {
            println!(
                "\n## porous hx — {} ({} -> {}, {} / {})\n",
                hx.arrangement, hx.inlet, hx.outlet, hx.fluid, hx.cold_fluid
            );
            println!(
                "core {:.0} mm³ (porosity {:.1}%, K_eff {:.4} mm², β {:.0} 1/m, a_v {:.0} 1/m, D_h {:.2} mm)",
                hx.core_volume_mm3,
                100.0 * hx.mean_porosity,
                hx.effective_permeability_mm2,
                hx.forchheimer_beta_per_m,
                hx.mean_area_density_per_m,
                hx.mean_hydraulic_diam_mm
            );
            println!(
                "hydraulics: Δp_hot {:.3} kPa (Darcy {:.1}%), Δp_cold {:.3} kPa, P_pump {:.3} W ({} Picard iters, Re_h {:.0})",
                hx.pressure_drop_kpa,
                hx.darcy_share_pct,
                hx.cold_pressure_drop_kpa,
                hx.pumping_power_w,
                hx.picard_iters,
                hx.mean_reynolds
            );
            println!(
                "conjugate ε–NTU: UA {:.2} W/K, NTU {:.3}, ε {:.3}, Q {:.1} W ({:.1} kW/L), T_hot {:.1} -> {:.2} °C, T_cold {:.1} -> {:.2} °C",
                hx.ua_w_k,
                hx.ntu,
                hx.effectiveness,
                hx.heat_duty_w,
                hx.power_density_kw_per_l,
                hx.hot_inlet_temp_c,
                hx.hot_outlet_temp_c,
                hx.cold_inlet_temp_c,
                hx.cold_outlet_temp_c
            );
        }
        print_system_summary(&a.system, true);
        print_channel_summary(&a.channel, true);
        if let Some(hdr) = raw_header {
            print_literate_verification(doc, hdr, &a, Some(&g), verify)?;
        } else if !doc.asserts.is_empty() {
            let synth = fsm::LiterateHeader {
                id: doc.name.clone(),
                asserts: doc.asserts.clone(),
                ..Default::default()
            };
            print_literate_verification(doc, &synth, &a, Some(&g), verify)?;
        } else if verify {
            return Err("no `assert` statements or `# === FIELDSMITH LITERATE CASE ===` header found for --verify".into());
        }
    } else {
        println!(
            "{}: {} elements (P2), {} DOF, element size {:.2} mm",
            doc.name, p.elements, p.dofs, p.element_size
        );
        println!(
            "mesh {:.0} ms, solve {:.0} ms, {} iterations, min dihedral {:.1}°",
            p.mesh_ms, p.solve_ms, p.iterations, p.quality.min_dihedral_deg
        );
        print_case_lines(&a.cases, "solid");
        println!(
            "fill {:?} {:?} cell {} mm: mass {:.2} g (solid {:.2} g), lattice {:.0}% of elements",
            fill.family,
            fill.mode,
            fill.cell,
            g.mass_g,
            g.solid_mass_g,
            100.0 * counts[1] as f64 / n
        );
        if counts[1] > 0 {
            println!(
                "achieved design lattice ρ {:.2}..{:.2}, σ_ref {:.2} MPa",
                rho.0, rho.1, g.sigma_ref
            );
        }
        let all_graded: Vec<CaseResult> = g
            .cases
            .iter()
            .chain(g.thermal_cases.iter())
            .cloned()
            .collect();
        print_case_lines(&all_graded, "graded");
        if let Some(ref hx) = g.hx {
            println!(
                "hx {} ({} -> {}): Δp {:.3} kPa, P_pump {:.3} W, ε {:.3}, Q {:.1} W ({:.1} kW/L), T_hot,out {:.2} °C, T_cold,out {:.2} °C",
                hx.arrangement,
                hx.inlet,
                hx.outlet,
                hx.pressure_drop_kpa,
                hx.pumping_power_w,
                hx.effectiveness,
                hx.heat_duty_w,
                hx.power_density_kw_per_l,
                hx.hot_outlet_temp_c,
                hx.cold_outlet_temp_c
            );
        }
        print_system_summary(&a.system, false);
        print_channel_summary(&a.channel, false);
        println!(
            "grade {:.0} ms, graded re-solve {:.0} ms",
            g.fill_ms, g.solve_ms
        );
    }
    Ok(())
}

/// `solve` with the declared-question flags (GOAL v0.4 section A): walk the rung
/// schedule, record each rung, and answer — stop inside the declared tolerance, spend
/// up to the declared budget, or refuse by name (exit 3) when the box cannot be met.
/// Every rung's wall time is one host measurement around mesh+solve; the record fields
/// are the engine's own numbers. Records append to the local costs store unless
/// --no-store; the store is also what seeds the estimator before the ladder has an
/// internal fit.
fn solve_ladder(doc: &Document, args: &[String]) -> Result<(), String> {
    let equilibrate = opt(args, "--equilibrate").is_some();
    if opt(args, "--dofs").is_some() || opt(args, "--h").is_some() {
        return Err(
            "the ladder chooses its own resolutions — drop --dofs/--h, or drop the ladder flags"
                .into(),
        );
    }
    if opt(args, "--modes").is_some() {
        return Err(
            "--modes and the ladder are separate questions — run them as separate solves".into(),
        );
    }
    if doc.fill.is_some() {
        return Err(
            "the ladder runs the solid path — remove the fill statement to use the declared-question modes"
                .into(),
        );
    }
    for w in doc.material_warnings() {
        eprintln!("warning: {w}");
    }
    let report = args.iter().any(|a| a == "--report");
    let no_store = args.iter().any(|a| a == "--no-store");

    let rungs: Vec<usize> = match opt(args, "--rungs") {
        None => DEFAULT_RUNGS.to_vec(),
        Some(s) => parse_rung_list(&s)?,
    };
    let tol_raw: Option<String> = opt(args, "--tolerance");
    let tolerance: Option<Tolerance> = match &tol_raw {
        Some(s) => Some(Tolerance::parse(s)?),
        None => None,
    };
    let budget_raw: Option<String> = opt(args, "--budget");
    let budget_ms: Option<f64> = match &budget_raw {
        Some(s) => Some(
            parse_budget(s)
                .map_err(|_| format!("bad --budget value: {s:?} — expect e.g. 30s or 2m"))?
                * 1000.0,
        ),
        None => None,
    };

    let mut decl = format!(
        "ladder: rungs {}",
        rungs
            .iter()
            .map(|r| r.to_string())
            .collect::<Vec<_>>()
            .join(" → ")
    );
    if let Some(t) = &tol_raw {
        decl += &format!(", tolerance {t}");
    }
    if let Some(b) = &budget_raw {
        decl += &format!(", budget {b}");
    }
    println!("{decl}");

    let machine = store::Machine::probe();
    let store_path = if no_store { None } else { store::store_path() };
    let store_rows = match &store_path {
        Some(p) => store::read_all(p),
        None => Vec::new(),
    };
    let leaves = expr::active_leaves(doc).len();

    // ONE verified loop (GOAL section C): the runner walks the schedule, streams the
    // rung records and notes through this sink — the CLI's prints ARE the sink's
    // implementation — and the answer lines below come from the same composition the
    // API envelope uses. The store rows here are the CLI's side effect; the runner
    // never writes the store.
    struct CliSink;
    impl question::Sink for CliSink {
        fn record(&mut self, rec: &RungRecord) {
            print_rung_streaming(rec);
        }
        fn note(&mut self, text: &str) {
            println!("{text}");
        }
    }
    let q = question::Question {
        rungs,
        tolerance: tolerance.map(|t| (t, tol_raw.clone().unwrap_or_default())),
        budget_ms,
        store_rows,
        machine: machine.clone(),
        clock,
        equilibrate,
    };
    let o = question::run(doc, &q, &mut CliSink).map_err(|e| e.0)?;
    let total_ms = o.total_ms;

    // Store the rung rows first: the refusal that may follow is still measured data,
    // and `costs` must see the run that just happened.
    if let Some(p) = &store_path {
        let rows: Vec<Row> = o
            .records
            .iter()
            .map(|r| Row {
                schema: store::SCHEMA,
                month: store::month_now(),
                platform: "cli".into(),
                engine: store::engine_identity(),
                cpu: machine.cpu.clone(),
                cores: machine.cores,
                ram_gb: machine.ram_gb,
                rung: r.rung,
                target_dofs: r.target_dofs,
                dofs: r.dofs,
                elements: r.elements,
                field_leaves: leaves,
                wall_ms: r.wall_ms,
                deflection_change_rel: r.change.map(|c| c.deflection_rel),
                vm_change_rel: r.change.map(|c| c.vm_rel),
            })
            .collect();
        if let Err(e) = store::append(p, &rows) {
            eprintln!("warning: {e}");
        }
    }

    if report {
        print_records_report(&o.records, total_ms);
    }

    // Cost fit over the rungs actually run, then projections and stored history for
    // the rungs the answer did not buy.
    if let Some(f) = o.fit {
        let r = match f.residual {
            Some(r) => format!("{:.0} %", 100.0 * r),
            None => "unmeasured (two rungs — the fit is exact by construction)".into(),
        };
        println!(
            "cost fit: wall ∝ DOF^{:.2} over {} rungs, fit residual {r}",
            f.exponent,
            o.records.len()
        );
    }
    for p in &o.projections {
        if let Some(fit_ms) = p.fit_ms {
            println!(
                "projection: rung at {target} DOF about {:.1} s (fit over {} rungs)",
                fit_ms / 1000.0,
                o.records.len(),
                target = p.target_dofs
            );
        }
        if let (Some(med), Some(n)) = (p.seed_ms, p.seed_n) {
            println!(
                "from your recorded runs ({} machine class, {target} DOF): median {:.1} s over {n} run(s)",
                machine.cpu,
                med / 1000.0,
                target = p.target_dofs
            );
        }
    }

    if let Some(m) = &o.met {
        println!("met: {}", question::met_text(m, total_ms));
    } else if let Some(u) = &o.unmet {
        // Tolerance declared and unmet: the named refusal (GOAL section A). The rung
        // records above already show the numbers; this is the answer to the question.
        REFUSED.store(true, Ordering::Relaxed);
        println!("refusal: {}", question::refusal_text(u));
    } else if let Some(r) = &o.stop_reason {
        println!("{r} — tolerance-free run, so nothing is unmet.");
    }
    Ok(())
}

/// One rung's streamed line: the schedule aim, what the mesh actually built, the wall
/// time, the tracked envelope, and the change estimate against the previous rung.
fn print_rung_streaming(r: &RungRecord) {
    println!(
        "rung {}: {} DOF aimed, {} achieved, {} elements, h {:.2} mm, {:.2} s",
        r.rung,
        r.target_dofs,
        r.dofs,
        r.elements,
        r.element_size_mm,
        r.wall_ms / 1000.0
    );
    println!(
        "  peak von Mises {:.2} MPa, max deflection {:.4} mm",
        r.tracked.vm_mpa, r.tracked.deflection_mm
    );
    if let Some(c) = &r.change {
        println!(
            "  change vs rung {}: deflection {:+.1} % ({:+.4} mm), von Mises {:+.1} % \
             ({:+.2} MPa) — estimates, not bounds",
            r.rung - 1,
            100.0 * c.deflection_rel,
            c.deflection_mm,
            100.0 * c.vm_rel,
            c.vm_mpa
        );
    }
}

/// The --report records table for a ladder run.
fn print_records_report(records: &[RungRecord], total_ms: f64) {
    if records.is_empty() {
        return;
    }
    println!("\n## rung records\n");
    println!(
        "| rung | DOF aimed | DOF | elements | h (mm) | wall (s) | Δ deflection | Δ von Mises |\n\
         | :-- | --: | --: | --: | --: | --: | :-- | :-- |"
    );
    for r in records {
        let (dd, dv) = match &r.change {
            Some(c) => (
                format!("{:+.1} %", 100.0 * c.deflection_rel),
                format!("{:+.1} %", 100.0 * c.vm_rel),
            ),
            None => ("—".into(), "—".into()),
        };
        println!(
            "| {} | {} | {} | {} | {:.2} | {:.2} | {} | {} |",
            r.rung,
            r.target_dofs,
            r.dofs,
            r.elements,
            r.element_size_mm,
            r.wall_ms / 1000.0,
            dd,
            dv
        );
    }
    println!(
        "\nchanges are rung-to-rung estimates, not bounds; total {:.1} s.",
        total_ms / 1000.0
    );
}

/// `api`: the one-shot headless verb (GOAL v0.4 section C, slice 1). Reads one JSON
/// request on stdin, writes one JSON envelope on stdout. `ok` and `refusal` both exit
/// 0 (a refusal is an answer); a `status: error` envelope still prints and then exits
/// 2 via API_ERR. The verb itself writes nothing and reads no files — the request
/// carries the document, and store seeding is the API crate's read-only look.
fn api_cmd(args: &[String]) -> Result<(), String> {
    // `--csv FILE` is the sweep table's headless route (M16): the sweep points land
    // as one CSV row each. The rows build from the typed response — the engine's own
    // floats, not the envelope string parsed back: serde_json's default float parse
    // is not correctly rounded (measured 1 ulp off on a 17-digit literal in V23's
    // own first run) and reparsing would print shifted digits into the cells.
    // Everything else stays on stdout.
    let csv = match args[0].as_str() {
        "api" => match args[1..] {
            [] => None,
            [ref a, ref p] if a == "--csv" => Some(p.clone()),
            _ => {
                return Err(
                    "api takes at most --csv FILE — the request on stdin carries everything\n\n"
                        .to_string()
                        + USAGE,
                )
            }
        },
        _ => unreachable!("run() dispatches the api verb with its name first"),
    };
    let mut input = String::new();
    std::io::Read::read_to_string(&mut std::io::stdin(), &mut input)
        .map_err(|e| format!("api: reading stdin: {e}"))?;
    let reply = fieldsmith_api::respond(&input);
    println!("{}", reply.body);
    if reply.is_error {
        API_ERR.store(true, Ordering::Relaxed);
    }
    if let Some(path) = csv {
        let resp = reply
            .response
            .as_ref()
            .ok_or_else(|| "api: its answer carries no typed envelope".to_string())?;
        if resp.sweep.is_none() {
            return Err(
                "api: --csv is a sweep-question option and the envelope carries \
                 no sweep answer"
                    .to_string(),
            );
        }
        let csv = fieldsmith_api::sweep_csv::sweep_csv(resp)?;
        let points = resp
            .sweep
            .as_ref()
            .map(|s| s.points.len())
            .unwrap_or_default();
        std::fs::write(&path, csv).map_err(|e| format!("api: writing {path}: {e}"))?;
        eprintln!("api: wrote {points} sweep point(s) to {path}");
    }
    Ok(())
}

/// `session`: host jobs for an enrolled worker (M15 slice 3). Binds where the user
/// says (default 127.0.0.1), prints the enrolment token ONCE, then — one job at a
/// time — sends the API request (the document as a `.fsmz` built at send time, grids
/// included) over the Noise channel and prints the worker's answer verbatim with the
/// host-measured wall. `--rate R` prices each rung: R per hour × the rung's own
/// measured wall (the worker's records, not the host's round trip). The question
/// flags mirror the solve verb's grammar; the API inside the worker answers with the
/// same envelope the `api` verb writes.
fn session_cmd(doc: &Document, args: &[String]) -> Result<(), String> {
    let bind = opt(args, "--bind").unwrap_or_else(|| "127.0.0.1".to_string());
    let port = match opt(args, "--port") {
        Some(s) => s
            .parse::<u16>()
            .map_err(|_| format!("bad --port value: {s}"))?,
        None => 0,
    };
    let rate = match opt(args, "--rate") {
        Some(s) => Some(
            s.parse::<f64>()
                .map_err(|_| format!("bad --rate value: {s} — expect a number, per hour"))?,
        ),
        None => None,
    };
    let once = args.iter().any(|a| a == "--once");
    let question = session_question(doc, args)?;
    for w in doc.material_warnings() {
        eprintln!("warning: {w}");
    }
    let docz = fsmz::save(doc)?;
    let request = serde_json::json!({
        "apiv": APIV,
        "docz": b64::encode(&docz),
        "question": question,
    })
    .to_string();

    let host = fieldsmith_worker::Host::bind(&bind, port)?;
    // The token is a credential: printed here, once, to the operator who asked. A
    // token in a shell history is the operator's disclosure, not this program's.
    println!("session: serving on {}", host.local_addr()?);
    println!("session token: {}", host.token().encode());
    println!(
        "session: enrol a worker with  fieldsmith worker enrol <token> <host:port>  \
         (point host:port at this machine's address on the worker's network)"
    );

    let mut served = 0u64;
    loop {
        // A failed exchange — a mid-job death, or a worker whose token does not match
        // (the psk mismatch surfaces here, see host.rs) — is logged and the loop
        // continues; under --once there is nothing to wait for, so the error is fatal.
        let outcome = match host.exchange(&request, &mut |l| println!("{l}")) {
            Ok(o) => o,
            Err(e) => {
                println!("session: job failed: {e}");
                if once {
                    return Err(e);
                }
                continue;
            }
        };
        served += 1;
        print!("{}", outcome.response);
        println!(); // the envelope ends without a newline of its own
        let v: serde_json::Value = serde_json::from_str(&outcome.response)
            .map_err(|e| format!("session: the answer did not parse as JSON: {e}"))?;
        if v.get("status").and_then(serde_json::Value::as_str) == Some("error") {
            API_ERR.store(true, Ordering::Relaxed);
        }
        if let (Some(rate), Some(records)) = (
            rate,
            v.pointer("/outcome/records")
                .and_then(serde_json::Value::as_array),
        ) {
            let mut billed_ms = 0.0;
            for (i, r) in records.iter().enumerate() {
                if let Some(w) = r.get("wall_ms").and_then(serde_json::Value::as_f64) {
                    billed_ms += w;
                    let rung = r
                        .get("rung")
                        .and_then(serde_json::Value::as_u64)
                        .map(|x| x.to_string())
                        .unwrap_or_else(|| i.to_string());
                    println!(
                        "cost: rung {rung} {:.1} s at {rate:.2}/h → rate × time = {:.4}",
                        w / 1000.0,
                        rate * w / 3_600_000.0
                    );
                }
            }
            println!(
                "session: host wall {:.1} s (handshake + transfer + solve); billed rung time {billed:.1} s",
                outcome.wall_ms / 1000.0,
                billed = billed_ms / 1000.0
            );
        }
        if once {
            break;
        }
    }
    println!("session: {served} job(s) served, exiting");
    Ok(())
}

/// The session's question: the solve verb's grammar, under the same mutual-exclusion
/// rules. The API inside the worker re-parses tolerance/budget and validates values —
/// one question grammar, one place (schema.rs), so the session only shapes the
/// request.
fn session_question(doc: &Document, args: &[String]) -> Result<QuestionSpec, String> {
    let ladder = opt(args, "--rungs").is_some()
        || opt(args, "--tolerance").is_some()
        || opt(args, "--budget").is_some();
    if ladder {
        if opt(args, "--dofs").is_some() || opt(args, "--h").is_some() {
            return Err(
                "the ladder chooses its own resolutions — drop --dofs/--h, or drop the ladder flags"
                    .into(),
            );
        }
        if opt(args, "--modes").is_some() {
            return Err(
                "--modes and the ladder are separate questions — run them as separate solves"
                    .into(),
            );
        }
        if doc.fill.is_some() {
            return Err(
                "the ladder runs the solid path — remove the fill statement to use the \
                 declared-question modes"
                    .into(),
            );
        }
        let rungs = match opt(args, "--rungs") {
            None => None,
            Some(s) => Some(parse_rung_list(&s)?),
        };
        return Ok(QuestionSpec::Ladder {
            rungs,
            tolerance: opt(args, "--tolerance"),
            budget: opt(args, "--budget"),
            equilibrate: opt(args, "--equilibrate").is_some(),
        });
    }
    let dofs = match opt(args, "--dofs") {
        Some(s) => Some(
            s.parse::<usize>()
                .map_err(|_| format!("bad --dofs value: {s}"))?,
        ),
        None => None,
    };
    let h = match opt(args, "--h") {
        Some(s) => Some(
            s.parse::<f64>()
                .map_err(|_| format!("bad --h value: {s}"))?,
        ),
        None => None,
    };
    if let Some(s) = opt(args, "--modes") {
        let n = s
            .parse::<usize>()
            .map_err(|_| format!("bad --modes value: {s}"))?;
        return Ok(QuestionSpec::Modes { n, dofs, h });
    }
    Ok(QuestionSpec::Solve {
        dofs,
        h,
        equilibrate: opt(args, "--equilibrate").is_some(),
    })
}

/// The `--rungs` schedule from its CLI string form — the solve and session verbs'
/// shared parse.
fn parse_rung_list(s: &str) -> Result<Vec<usize>, String> {
    let bad = || {
        format!(
            "bad --rungs value: {s} — comma-separated increasing DOF targets, \
             e.g. 30000,150000 (a ladder needs at least two rungs: the change \
             estimate needs a baseline)"
        )
    };
    let v: Vec<usize> = s
        .split(',')
        .map(|t| t.trim().parse::<usize>())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| bad())?;
    if v.len() < 2 || !v.windows(2).all(|w| w[0] < w[1]) {
        return Err(bad());
    }
    Ok(v)
}

/// `worker`: `enrol` stores the session's token; no subcommand serves jobs (outbound
/// only — the worker listens on no port). Artifacts under `--artifacts DIR` are the
/// only writes this verb makes; `--once` serves a single job and exits.
fn worker_cmd(args: &[String]) -> Result<(), String> {
    match args.get(1).map(String::as_str) {
        None => worker_serve(args),
        // Flags belong to serve mode (`worker --once --artifacts DIR`), not the
        // subcommand column.
        Some(f) if f.starts_with("--") => worker_serve(args),
        Some("enrol") => worker_enrol(args),
        Some(other) => Err(format!(
            "worker: unknown subcommand {other:?} — `enrol T host:port` or a plain `worker`\n\n"
        ) + USAGE),
    }
}

/// The stored token's file, or the reason there isn't one.
fn token_path() -> Result<std::path::PathBuf, String> {
    match std::env::var("FIELDSMITH_TOKEN_DIR") {
        Ok(d) => Ok(std::path::PathBuf::from(d).join("worker-token.json")),
        Err(_) => std::env::var("HOME")
            .map(|h| std::path::PathBuf::from(h).join(".config/fieldsmith/worker-token.json"))
            .map_err(|_| "worker: no HOME — set HOME or FIELDSMITH_TOKEN_DIR".to_string()),
    }
}

/// `worker enrol T host:port`: parse, validate, store 0600. The token never echoes.
fn worker_enrol(args: &[String]) -> Result<(), String> {
    let token_raw = args.get(2).ok_or(
        "worker enrol: missing the token — copy the `session token:` line the host printed",
    )?;
    let addr = args
        .get(3)
        .ok_or("worker enrol: missing host:port — copy the address line the host printed")?;
    // Validate the credential's form before anything is stored: a malformed token
    // never lands on disk.
    fieldsmith_worker::Token::parse(token_raw)?;
    let (host, port) = addr
        .split_once(':')
        .ok_or_else(|| format!("worker enrol: {addr:?} is not host:port"))?;
    let port: u16 = port
        .parse()
        .map_err(|e| format!("worker enrol: bad port in {addr:?}: {e}"))?;
    let dir =
        match std::env::var("FIELDSMITH_TOKEN_DIR") {
            Ok(d) => std::path::PathBuf::from(d),
            Err(_) => match std::env::var("HOME") {
                Ok(h) => std::path::PathBuf::from(h).join(".config/fieldsmith"),
                Err(_) => return Err(
                    "worker enrol: no HOME for the token file — set HOME or FIELDSMITH_TOKEN_DIR"
                        .into(),
                ),
            },
        };
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    std::fs::create_dir_all(&dir)
        .and_then(|_| std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)))
        .map_err(|e| format!("worker enrol: {dir:?}: {e}"))?;
    let path = dir.join("worker-token.json");
    let stored = serde_json::json!({
        "v": 1,
        "host": host,
        "port": port,
        "token": token_raw,
    });
    let mut f = std::fs::OpenOptions::new()
        .mode(0o600)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&path)
        .map_err(|e| format!("worker enrol: {}: {e}", path.display()))?;
    {
        use std::io::Write;
        f.write_all(stored.to_string().as_bytes())
            .map_err(|e| format!("worker enrol: {}: {e}", path.display()))?;
    }
    println!(
        "worker: token stored at {} for {host}:{port} — start with `fieldsmith worker`",
        path.display()
    );
    Ok(())
}

/// The worker loop against the stored token. `--once` gets a tight retry budget (the
/// host may still be binding); a serving worker retries at a slower cadence forever.
fn worker_serve(args: &[String]) -> Result<(), String> {
    let artifacts = opt(args, "--artifacts").map(std::path::PathBuf::from);
    let once = args.iter().any(|a| a == "--once");
    let path = token_path()?;
    let text = std::fs::read_to_string(&path).map_err(|e| {
        format!(
            "worker: no stored token at {} — run `fieldsmith worker enrol T host:port` first ({e})",
            path.display()
        )
    })?;
    let v: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("worker: {}: {e}", path.display()))?;
    let token_raw = v
        .get("token")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| format!("worker: {} has no token field", path.display()))?;
    let host = v
        .get("host")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| format!("worker: {} has no host field", path.display()))?
        .to_string();
    let port =
        v.get("port")
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| format!("worker: {} has no port field", path.display()))? as u16;
    let token = fieldsmith_worker::Token::parse(token_raw)?;
    let opts = fieldsmith_worker::RunOpts {
        once,
        artifacts,
        reconnect_ms: if once { 500 } else { 5_000 },
        max_attempts: if once { Some(30) } else { None },
    };
    let mut any_error = false;
    let r = fieldsmith_worker::run(
        &token,
        &host,
        port,
        &opts,
        &mut |l| println!("{l}"),
        &mut |req| {
            let reply = fieldsmith_api::respond(req);
            if reply.is_error {
                any_error = true;
            }
            reply.body
        },
    );
    // An errored job is delivered as its envelope (the worker keeps answering) — but
    // the process leaves exit 2 behind, the api verb's contract.
    if any_error {
        API_ERR.store(true, Ordering::Relaxed);
    }
    r
}

/// `costs`: the redaction preview. Prints the last run's rows exactly as the
/// `data/costs/` CSV, plus the cost fit and a projection. Reads the store; writes
/// nothing, ever — contribution is the user opening a pull request, not this command.
fn costs_cmd(args: &[String]) -> Result<(), String> {
    if args.len() > 1 {
        return Err("costs takes no document\n\n".to_string() + USAGE);
    }
    let path = store::store_path()
        .ok_or("costs: no store location — set HOME or FIELDSMITH_COSTS_STORE")?;
    let rows = store::read_all(&path);
    if rows.is_empty() {
        println!("no local records — run `fieldsmith solve FILE --tolerance ...` or with `--rungs` and rungs record as they run");
        return Ok(());
    }
    let start = rows.iter().rposition(|r| r.rung == 0).unwrap_or(0);
    let run = &rows[start..];
    println!(
        "# last run: {} rung(s); the rows below are exactly what a contribution PR would add — write-access: none",
        run.len()
    );
    println!("{CSV_HEADER}");
    for r in run {
        println!("{}", r.csv());
    }
    let pts: Vec<(f64, f64)> = run.iter().map(|r| (r.dofs as f64, r.wall_ms)).collect();
    match CostFit::of(&pts) {
        Some(f) => {
            let res = match f.residual {
                Some(r) => format!("{:.0} %", 100.0 * r),
                None => "unmeasured (two rungs)".into(),
            };
            println!("cost fit: wall ∝ DOF^{:.2}, fit residual {res}", f.exponent);
            println!(
                "at a 5× refined rung ({} DOF): about {:.1} s",
                run.last().unwrap_or(&rows[start]).dofs * 5,
                f.project(5.0 * run.last().unwrap_or(&rows[start]).dofs as f64) / 1000.0
            );
        }
        None => println!("cost fit: the last run has too few rows for a projection"),
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => {
            // A refusal is a successfully-run answer (its named text is on stdout) with
            // its own exit code, so scripts can ask for the box and hear "not met".
            if REFUSED.load(Ordering::Relaxed) {
                ExitCode::from(REFUSAL_EXIT)
            } else if API_ERR.load(Ordering::Relaxed) {
                ExitCode::from(2)
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_all_analytic_fsm_assert_contracts() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("examples")
            .join("analytic");
        let mut entries: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("fsm"))
            .collect();
        entries.sort_by_key(|e| e.path());
        assert!(
            entries.len() >= 19,
            "expected at least 19 analytic .fsm benchmarks (A1-A25), got {}",
            entries.len()
        );

        let mut total_asserts = 0usize;
        for entry in entries {
            let path = entry.path();
            let raw = std::fs::read_to_string(&path).unwrap();
            let hdr = fsm::parse_literate_header(&raw)
                .unwrap_or_else(|| panic!("{}: missing literate header", path.display()));
            let doc = fsm::parse(&raw).unwrap();
            let assert_count = if !doc.asserts.is_empty() {
                doc.asserts.len()
            } else {
                hdr.asserts.len()
            };
            assert!(
                assert_count > 0,
                "{}: expected at least 1 @assert or assert contract",
                path.display()
            );
            total_asserts += assert_count;
            let check_at = |dofs: usize| -> Result<bool, String> {
                let res = Resolution::Dofs(dofs);
                let (_, _, rep) =
                    fieldsmith_core::contracts::verify_document(&doc, Some(&raw), res, clock)
                        .map_err(|e| format!("{e:?}"))?;
                Ok(rep.all_passed)
            };
            if !check_at(15_000).unwrap_or(false) {
                let res = Resolution::Dofs(150_000);
                let (_, _, rep) =
                    fieldsmith_core::contracts::verify_document(&doc, Some(&raw), res, clock)
                        .expect("verify_document");
                for out in &rep.outcomes {
                    assert!(
                        out.passed,
                        "{} failed @assert '{}' ({}): live={}, target={}, err={}",
                        hdr.id, out.label, out.metric, out.value, out.target, out.error_or_margin
                    );
                }
            }
        }
        assert!(
            total_asserts >= 50,
            "expected at least 50 live @assert contracts across A1-A25, got {total_asserts}"
        );
    }

    #[test]
    fn verify_all_tutorial_fsm_assert_contracts() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("examples")
            .join("tutorials");
        let mut entries: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("fsm"))
            .collect();
        entries.sort_by_key(|e| e.path());
        assert!(
            entries.len() >= 10,
            "expected at least 10 tutorial .fsm files (T1-T7, T14, T15, T19), got {}",
            entries.len()
        );

        let mut total_asserts = 0usize;
        for entry in entries {
            let path = entry.path();
            let raw = std::fs::read_to_string(&path).unwrap();
            let hdr = fsm::parse_literate_header(&raw)
                .unwrap_or_else(|| panic!("{}: missing literate header", path.display()));
            let doc = fsm::parse(&raw).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            let assert_count = if !doc.asserts.is_empty() {
                doc.asserts.len()
            } else {
                hdr.asserts.len()
            };
            assert!(
                assert_count > 0,
                "{}: expected at least 1 @assert or assert contract",
                path.display()
            );
            total_asserts += assert_count;
            assert!(
                raw.lines()
                    .any(|l| l.trim() == "solve" || l.trim().starts_with("solve ")),
                "{}: tutorial .fsm must end with a `solve` statement",
                path.display()
            );
            if doc.loads.is_empty() && doc.thermal_cases().is_empty() && doc.solve.modes.is_none() {
                assert!(
                    !hdr.mcp_steps.is_empty(),
                    "{}: starter tutorial with incomplete initial setup must declare # @mcp: authoring steps",
                    path.display()
                );
                continue;
            }
            let check_at = |dofs: usize| -> Result<bool, String> {
                let res = Resolution::Dofs(dofs);
                let (_, _, rep) =
                    fieldsmith_core::contracts::verify_document(&doc, Some(&raw), res, clock)
                        .map_err(|e| format!("{e:?}"))?;
                Ok(rep.all_passed)
            };
            if !check_at(15_000).unwrap_or(false) {
                let res = Resolution::Dofs(150_000);
                let (_, _, rep) =
                    fieldsmith_core::contracts::verify_document(&doc, Some(&raw), res, clock)
                        .expect("verify_document");
                for out in &rep.outcomes {
                    assert!(
                        out.passed,
                        "{} failed @assert '{}' ({}): live={}, target={}, err={}",
                        hdr.id, out.label, out.metric, out.value, out.target, out.error_or_margin
                    );
                }
            }
        }
        assert!(
            total_asserts >= 30,
            "expected at least 30 live @assert contracts across tutorials, got {total_asserts}"
        );
    }

    #[test]
    fn verify_a19_t19_parametric_clinching_x_sweep() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("examples")
            .join("analytic")
            .join("A19-sheet-metal-clinching-lee-kim-breda.fsm");
        let raw = std::fs::read_to_string(&root).unwrap();
        let mut masses = Vec::new();
        for x_val in ["0.50", "0.85", "1.25"] {
            let modified = raw.replace("let X = 0.85", &format!("let X = {x_val}"));
            let doc = fsm::parse(&modified).unwrap();
            let a8 = analyse(&doc, Resolution::Dofs(8_000), clock)
                .unwrap_or_else(|e| panic!("A19 X={x_val} failed at 8k DOFs: {}", e.0));
            assert!(a8.cases[0].solve.converged);
            let a12 = analyse(&doc, Resolution::Dofs(12_000), clock)
                .unwrap_or_else(|e| panic!("A19 X={x_val} failed at 12k DOFs: {}", e.0));
            assert!(a12.cases[0].solve.converged);
            masses.push(a12.mass_g);
        }
        // As residual bottom coin thickness X increases from 0.50 to 1.25 mm, punch pit depth
        // h = 3.8 - X decreases, so the 3D clinched coupon mass must genuinely increase.
        assert!(
            masses[0] < masses[2],
            "expected parametric punch_pit depth (h = 3.8 - X) to change 3D mass: {masses:?}"
        );
    }
}
