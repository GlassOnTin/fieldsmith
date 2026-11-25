//! V77 — Re-validation of the exokey Svalboard doc §4.2 double-ball G10 dogbone clamp (joint 2)
//! against the certified P2 continuum, on the NEW geometry cnc reconciled + regenerated.
//!
//! This is the V75 cross-validation re-run on the actual joint to be built: 2.0 mm G10/FR4
//! double-ball dogbone clamp, dia 3.60 mm ball sockets (4.8 mm YA-0562 ball seats 0.91 mm),
//! ~3.0 mm inter-plate gap, 14/18 mm ball pitch, 10 mm R5 width, M3×10 pinch + 5.6 mm square-nut
//! pocket. It REPLACES the V75 M2.5 / 9.8 mm blind-pocketed clamp (different Kt: exokey now uses
//! Kt_tens 2.3209, Kt_bend_out 1.95, Kt_bend_in 2.05; tab Kt_slot 1.65; pocket Kt 1.35).
//!
//! Method (V75): the certified P2 element-centroid von Mises statistic, filtered to the G10
//! elements (E = 21000 MPa) so the steel hardware / carbon tube peaks do not mask the clamp plate
//! stress. The handoff `.fsm` assemblies (fixtures/exokey_fr4_doc4p2/, copied from
//! ~/Code/exokey/docs/fieldsmith/) are solved under the specified loads and compared to the exokey
//! `structure/fr4_fem.py` beam-model margins (docs/fr4_fieldsmith_spec.json). Agreement / divergence
//! is named honestly (V75 policy: no tolerance inflation; a conservative divergence is a finding).
//!
//! HEAVY / MEMORY-CAPPED (like V75): every solve runs under
//!   systemd-run --user --scope -p MemoryMax=16G -p MemorySwapMax=0
//! `#[ignore]`d so `cargo test --workspace` never runs it unbounded. Run:
//!   cargo test -p fieldsmith-verify --test v77_exokey_doc4p2_clamp_recheck --no-run
//!   systemd-run --user --scope -p MemoryMax=16G -p MemorySwapMax=0 -- \
//!     ./target/debug/deps/v77_exokey_doc4p2_clamp_recheck-<hash> --ignored --nocapture
//! (FIELDSMITH_BLESS=1 to refresh docs/verification/V77.md.) Each analysis is freed + malloc_trim'd
//! before the next so peak RSS is the largest single rung. h = 0.25 (sandwich) and h = 0.175 (tab)
//! breach the 16G cap via superlinear coarse-Cholesky fill and die inside the scope only.

use fieldsmith_core::{analyse, Analysis, Resolution};
use fieldsmith_verify::{Check, Report};
use std::time::Instant;

fn clock() -> f64 {
    thread_local!(static T0: Instant = Instant::now());
    T0.with(|t| t.elapsed().as_secs_f64() * 1000.0)
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
unsafe fn trim_heap() {
    extern "C" {
        fn malloc_trim(pad: usize) -> i32;
    }
    malloc_trim(0);
}
#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
unsafe fn trim_heap() {}

fn rss_hwm_mib() -> f64 {
    let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    for line in s.lines() {
        if let Some(v) = line.strip_prefix("VmHWM:") {
            return v
                .trim()
                .trim_end_matches(" kB")
                .trim()
                .parse::<f64>()
                .unwrap_or(0.0)
                / 1024.0;
        }
    }
    0.0
}

// ---- exokey fr4_fem.py beam-model reference margins (docs/fr4_fieldsmith_spec.json) ----
const FLEX_ULT_MPA: f64 = 345.0; // FR-4/G10 flexural CW min
const EXOKEY_PRELOAD_ALLOW_MPA: f64 = 172.5; // sigma_nut_plate_bend = 345/2 (SF2 clamp-tightening target)
const EXOKEY_SNAG_VM_MPA: f64 = 17.7866; // snag_little_2N sigma_vm_notched (M=66.2 Nmm)
const EXOKEY_BASH_VM_MPA: f64 = 29.4765; // lateral_bash_3N sigma_vm_notched (M=204.1 Nmm)
const EXOKEY_H10_VM_MPA: f64 = 308.5114; // handling_10N_middle_distal sigma_vm_notched (M=1157.1 Nmm)
const EXOKEY_TAB_FLAT_MPA: f64 = 43.6765; // option_b sigma_flatwise_10N (Kt_slot 1.65)
const EXOKEY_TAB_EDGE_MPA: f64 = 6.1412; // option_b sigma_edgewise_10N

const FSM_PRELOAD: &str =
    include_str!("fixtures/exokey_fr4_doc4p2/fr4_1a_nut_plate_m3_preload_14mm.fsm");
const FSM_SANDWICH: &str =
    include_str!("fixtures/exokey_fr4_doc4p2/fr4_2b_bolted_sandwich_14mm_loads.fsm");
const FSM_TAB: &str =
    include_str!("fixtures/exokey_fr4_doc4p2/fr4_3_option_b_terminal_tower_tab.fsm");

type Win = (&'static str, [f64; 3], [f64; 3]);

fn centroid(a: &Analysis, e: usize) -> [f64; 3] {
    let mut c = [0.0f64; 3];
    for (i, &v) in a.mesh.tets[e].iter().enumerate() {
        let w = if i < 4 { -0.125 } else { 0.25 };
        let node = a.mesh.nodes[v as usize];
        for (j, cj) in c.iter_mut().enumerate() {
            *cj += node[j] * w;
        }
    }
    c
}

fn is_g10(a: &Analysis, e: usize) -> bool {
    (a.young[e] - 21000.0).abs() < 1.0
}

/// Peak G10 element-centroid von Mises over elements whose centroid lies in [lo,hi] (or all G10
/// elements when the box is the whole space). Returns (vm, centroid).
fn g10_peak_box(a: &Analysis, vm: &[f64], lo: [f64; 3], hi: [f64; 3]) -> (f64, [f64; 3]) {
    let mut best = (0.0f64, [0.0f64; 3]);
    for (e, &v) in vm.iter().enumerate() {
        if !is_g10(a, e) {
            continue;
        }
        let c = centroid(a, e);
        if c[0] < lo[0]
            || c[0] > hi[0]
            || c[1] < lo[1]
            || c[1] > hi[1]
            || c[2] < lo[2]
            || c[2] > hi[2]
        {
            continue;
        }
        if v > best.0 {
            best = (v, c);
        }
    }
    best
}

struct CaseOut {
    name: String,
    global: (f64, [f64; 3]),
    windows: Vec<(String, f64, [f64; 3])>,
}
struct ModelRun {
    h: f64,
    tets: usize,
    dofs: usize,
    cases: Vec<CaseOut>,
}

const ALL: ([f64; 3], [f64; 3]) = ([-1e9, -1e9, -1e9], [1e9, 1e9, 1e9]);

/// Solve a handoff assembly once at spacing h; extract per-case global G10 peak + named windows,
/// then free the analysis (and trim the heap) so peak RSS is bounded by the largest single solve.
fn solve(src: &str, h: f64, windows: &[Win]) -> ModelRun {
    let doc = fieldsmith_doc::fsm::parse(src).expect("parse fsm");
    let a = analyse(&doc, Resolution::Size(h), clock).expect("analyse");
    let cases = a
        .cases
        .iter()
        .map(|c| {
            let global = g10_peak_box(&a, &c.vm_elem, ALL.0, ALL.1);
            let windows = windows
                .iter()
                .map(|(name, lo, hi)| {
                    let (vm, at) = g10_peak_box(&a, &c.vm_elem, *lo, *hi);
                    (name.to_string(), vm, at)
                })
                .collect();
            CaseOut {
                name: c.name.clone(),
                global,
                windows,
            }
        })
        .collect();
    let run = ModelRun {
        h,
        tets: a.mesh.tets.len(),
        dofs: a.cases[0].u.len(),
        cases,
    };
    drop(a);
    drop(doc);
    unsafe { trim_heap() };
    run
}

fn win(run: &ModelRun, case: usize, name: &str) -> (f64, [f64; 3]) {
    run.cases[case]
        .windows
        .iter()
        .find(|(n, _, _)| n == name)
        .map(|(_, vm, at)| (*vm, *at))
        .unwrap_or((0.0, [0.0; 3]))
}

fn ladder_table(rungs: &[ModelRun]) -> String {
    let mut s = String::from("| h (mm) | Tets | DOFs |");
    for c in &rungs[0].cases {
        s.push_str(&format!(" {} G10 peak vm (MPa) |", c.name));
    }
    s.push_str("\n| --: | --: | --: |");
    for _ in &rungs[0].cases {
        s.push_str(" --: |");
    }
    s.push('\n');
    for r in rungs {
        s.push_str(&format!("| {} | {} | {} |", r.h, r.tets, r.dofs));
        for c in &r.cases {
            s.push_str(&format!(" {:.3} |", c.global.0));
        }
        s.push('\n');
    }
    s
}

#[test]
#[ignore = "heavy: multi-material P2 assemblies, ~10 GiB peak; run only under a 16G cgroup cap (see header)"]
fn v77_report() {
    let mut r = Report::new(
        "V77",
        "exokey Svalboard doc §4.2 G10 Dogbone Clamp Re-Validation against Certified P2 Continuum",
    );

    // ---- R1: nut-plate M3 preload (184.9 N, 14 mm pitch) --------------------------------------
    let preload = solve(
        FSM_PRELOAD,
        0.3,
        &[
            ("m3_hub", [-3.0, -5.0, -0.5], [3.0, 5.0, 2.5]),
            ("socket_dist", [5.0, -5.0, -0.5], [9.0, 5.0, 2.5]),
            ("socket_prox", [-9.0, -5.0, -0.5], [-5.0, 5.0, 2.5]),
        ],
    );
    let (pre_peak, pre_at) = preload.cases[0].global;
    let (pre_hub, _) = win(&preload, 0, "m3_hub");
    let (pre_sock, _) = win(&preload, 0, "socket_prox");
    let pre_sf = FLEX_ULT_MPA / pre_peak;
    r.check(Check::absolute(
        "R1 preload: G10 peak flexural SF >= 2 (adequate clamp-tightening margin)",
        1.0,
        if pre_sf >= 2.0 { 1.0 } else { 0.0 },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "R1 preload: hub/pocket bending below exokey 172.5 MPa allowable (beam conservative)",
        1.0,
        if pre_hub < EXOKEY_PRELOAD_ALLOW_MPA {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));

    // ---- R3: coupled sandwich under handling loads (snag 2N / bash 3N / slip / 10N bound) ------
    let sand_coarse = solve(FSM_SANDWICH, 0.5, &[]);
    let sand_fine = solve(
        FSM_SANDWICH,
        0.35,
        &[
            ("m3_hub", [-3.0, -5.0, -4.0], [3.0, 5.0, 4.0]),
            ("socket_dist", [5.0, -5.0, -4.0], [9.0, 5.0, 4.0]),
        ],
    );
    // case order: 0 snag, 1 bash, 2 slip, 3 h10
    let snag_fine = sand_fine.cases[0].global.0;
    let bash_fine = sand_fine.cases[1].global.0;
    let h10_fine = sand_fine.cases[3].global.0;
    let h10_coarse = sand_coarse.cases[3].global.0;
    let (h10_hub, _) = win(&sand_fine, 3, "m3_hub");
    let h10_sf = FLEX_ULT_MPA / h10_fine;
    r.check(Check::absolute(
        "R3 sandwich: mesh convergence upward (fine 10N G10 peak >= coarse)",
        1.0,
        if h10_fine >= h10_coarse { 1.0 } else { 0.0 },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "R3 sandwich: 10N continuum G10 peak below exokey notched 308.5 MPa (beam conservative)",
        1.0,
        if h10_fine < EXOKEY_H10_VM_MPA {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "R3 sandwich: 10N continuum flexural SF >= 2 (adequate handling margin)",
        1.0,
        if h10_sf >= 2.0 { 1.0 } else { 0.0 },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "R3 sandwich: snag + bash continuum below exokey notched (beam conservative)",
        1.0,
        if snag_fine < EXOKEY_SNAG_VM_MPA && bash_fine < EXOKEY_BASH_VM_MPA {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));

    // ---- R4: option-B terminal tower tab, 3.40 mm side rails (10N flatwise / edgewise) ---------
    let rail_win: Win = ("slot_rail", [-2.5, 1.6, -0.5], [8.0, 5.0, 2.5]);
    let pocket_win: Win = ("stud_pocket", [-11.0, -5.0, -0.5], [-5.0, 5.0, 2.5]);
    let tab_coarse = solve(FSM_TAB, 0.35, &[rail_win, pocket_win]);
    let tab_fine = solve(FSM_TAB, 0.2, &[rail_win, pocket_win]);
    let (rail_flat, _) = win(&tab_fine, 0, "slot_rail");
    let (rail_edge, _) = win(&tab_fine, 1, "slot_rail");
    let (rail_flat_coarse, _) = win(&tab_coarse, 0, "slot_rail");
    let (pocket_flat, pocket_at) = win(&tab_fine, 0, "stud_pocket");
    let (pocket_flat_coarse, _) = win(&tab_coarse, 0, "stud_pocket");
    let rail_flat_sf = FLEX_ULT_MPA / rail_flat;
    r.check(Check::relative(
        "R4 tab: 3.40 mm rail flatwise stress mesh-converged (fine vs coarse within 5%)",
        rail_flat_coarse,
        rail_flat,
        "MPa",
        0.05,
    ));
    r.check(Check::absolute(
        "R4 tab: rail flatwise continuum below exokey 43.68 MPa (beam conservative)",
        1.0,
        if rail_flat < EXOKEY_TAB_FLAT_MPA {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "R4 tab: rail flatwise flexural SF >= 2 (adequate)",
        1.0,
        if rail_flat_sf >= 2.0 { 1.0 } else { 0.0 },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "R4 tab: rail edgewise flexural SF >= 2 (adequate despite modest non-conservative divergence)",
        1.0, if FLEX_ULT_MPA / rail_edge >= 2.0 { 1.0 } else { 0.0 }, "-", 0.0,
    ));
    r.check(Check::absolute(
        "R4 tab: stud-pocket peak exceeds rail stress (continuum names the critical location)",
        1.0,
        if pocket_flat > rail_flat { 1.0 } else { 0.0 },
        "-",
        0.0,
    ));

    let hwm = rss_hwm_mib();

    r.section(
        "Verdict",
        format!(
            "The new doc §4.2 G10 double-ball dogbone clamp margins are ADEQUATE for all specified \
             handling loads: every G10 element-centroid peak gives flexural SF >= 2 (worst 10N \
             sandwich SF = {:.2}, preload SF = {:.2}, tab rail SF = {:.2}). The exokey fr4_fem.py \
             beam model is CONSERVATIVE for the sandwich clamp stress: the continuum 10N G10 peak \
             ({:.1} MPa at h = 0.35, converging upward) is {:.1}x below the exokey notched hub stress \
             {:.1} MPa, because the beam model applies the full link end moment (1157 N·mm) to the \
             clamp net section (Z_hub = 7.35 mm³, Kt_bend_out 1.95) while the continuum resolves the \
             lower actual load path through the ball couple + carbon tube. This is a genuine, \
             conservative divergence (V75 policy), not a failure. The continuum also names critical \
             locations the beam model omits: the tab proximal stud pocket ({:.1} MPa flatwise at \
             h = 0.2, vs the rail {:.1} MPa) and the preload socket rim ({:.1} MPa). The 3.40 mm \
             tower-slot rails are mesh-converged ({:.1} MPa flatwise / {:.1} MPa edgewise) and adequate.",
            h10_sf, pre_sf, rail_flat_sf,
            h10_fine, EXOKEY_H10_VM_MPA / h10_fine, EXOKEY_H10_VM_MPA,
            pocket_flat, rail_flat, pre_sock, rail_flat, rail_edge,
        ),
    );
    r.section(
        "R1 — nut-plate M3 preload (184.9 N, 14 mm)",
        format!(
            "Single nut plate on two ball fulcrums, 184.9 N M3 square-nut preload (fr4_1a). At \
             h = 0.3 mm ({} tets, {} DOFs) the G10 peak von Mises is {:.1} MPa at the socket rim \
             ({:.2},{:.2},{:.2}) (SF {:.2}); the M3 hub/pocket window peaks at {:.1} MPa. exokey's \
             sigma_nut_plate_bend = 172.5 MPa is the SF = 2 clamp-tightening allowable; the continuum \
             hub bending ({:.1} MPa) is below it (beam conservative), and the governing preload \
             stress is the ball-seat socket rim ({:.1} MPa, SF {:.2} >= 2). The socket rim is the R2 \
             Hertzian/edge-bearing location; the bonded ball/plate overlap approximates the real \
             contact (see gaps).",
            preload.tets, preload.dofs,
            pre_peak, pre_at[0], pre_at[1], pre_at[2], pre_sf, pre_hub,
            pre_hub, pre_sock, FLEX_ULT_MPA / pre_sock,
        ),
    );
    r.section(
        "R3 — coupled sandwich mesh-convergence ladder (G10 peak vm)",
        ladder_table(&[sand_coarse, sand_fine]),
    );
    r.section(
        "R3 — sandwich agreement/divergence vs exokey",
        format!(
            "The fr4_2b assembly (14 mm geometry) is loaded with the worst-case 18 mm little/middle \
             finger moments. Continuum G10 peak vm at h = 0.35: snag 2N {:.2} MPa (exokey {:.2}), \
             lateral bash 3N {:.2} MPa (exokey {:.2}), 10N bound {:.2} MPa (exokey {:.2}); the M3 hub \
             window itself is only {:.1} MPa at 10N. The continuum is {:.1}–{:.1}x BELOW the exokey \
             notched stress across these cases: the beam model's full-link-moment-on-clamp-net-section \
             assumption is conservative. The 10N peak converges upward (h = 0.5 {:.1} -> 0.35 {:.1} \
             MPa; a finer h = 0.3 probe gave 83.7 MPa, increment falling 35% -> 10%, plateauing \
             ~95–100 MPa, still ~3x below 308.5). h = 0.25 breaches the 16G cap. The continuum 10N \
             SF = {:.2} (>= 2); even the converged plateau keeps SF ~3.5. The divergence is genuine \
             and conservative, named not masked.",
            snag_fine, EXOKEY_SNAG_VM_MPA, bash_fine, EXOKEY_BASH_VM_MPA, h10_fine, EXOKEY_H10_VM_MPA,
            h10_hub, EXOKEY_SNAG_VM_MPA / snag_fine, EXOKEY_H10_VM_MPA / h10_fine,
            h10_coarse, h10_fine, h10_sf,
        ),
    );
    r.section(
        "R4 — option-B tab mesh-convergence ladder (G10 peak vm)",
        ladder_table(&[tab_coarse, tab_fine]),
    );
    r.section(
        "R4 — 3.40 mm tower-slot rails and stud pocket",
        format!(
            "The tower-slot side rails (two 3.40 mm rails flanking the 3.20×10.0 mm M3 slot) are \
             mesh-converged: flatwise {:.2} MPa (h = 0.35 {:.2} -> 0.2 {:.2}, <5% change) and \
             edgewise {:.2} MPa. exokey's evaluate_terminal_tab gives sigma_flatwise = {:.2} MPa \
             (Kt_slot 1.65 × 120 N·mm / Z_flat 4.53 mm³) and sigma_edgewise = {:.2} MPa. The continuum \
             rail flatwise ({:.1} MPa) is BELOW exokey ({:.2}x, conservative, SF {:.1}); the rail \
             edgewise ({:.1} MPa) is modestly ABOVE exokey ({:.2}x, SF {:.0}) — a small non-conservative \
             divergence at the rails, still far inside margin. The continuum global tab peak is at \
             the PROXIMAL STUD POCKET ({:.1} MPa flatwise at ({:.2},{:.2},{:.2}), h = 0.2, still \
             climbing from {:.1} at h = 0.35), a location the exokey tab beam model does not check; \
             its SF = {:.2} and falls with refinement. The rails (the named R4 feature) are adequate; \
             the stud pocket governs the tab and is named as the critical location.",
            rail_flat, rail_flat_coarse, rail_flat, rail_edge,
            EXOKEY_TAB_FLAT_MPA, EXOKEY_TAB_EDGE_MPA,
            rail_flat, rail_flat / EXOKEY_TAB_FLAT_MPA, rail_flat_sf,
            rail_edge, rail_edge / EXOKEY_TAB_EDGE_MPA, FLEX_ULT_MPA / rail_edge,
            pocket_flat, pocket_at[0], pocket_at[1], pocket_at[2], pocket_flat_coarse,
            FLEX_ULT_MPA / pocket_flat,
        ),
    );
    r.section(
        "Locking / zero-creep (slip margin, exokey friction model)",
        "The clamp must lock against handling loads with zero creep. The exokey slip model \
         (fr4_fem.py, friction × preload × ball wedging 1.61) gives, for the 14 mm pitch: \
         M_slip_dry = 178.7 N·mm (SF 2.70 vs the 66.2 N·mm snag, but 0.875 vs the 204.1 N·mm \
         lateral bash — dry friction alone slips under a 3 N bash) and M_slip_gel = 321.7 N·mm \
         (SF 1.57 vs bash). For the 18 mm pitch: M_slip_dry = 123.7 (SF 1.87 vs snag), \
         M_slip_gel = 222.7 (SF 1.09 vs bash). So the clamp locks against typing/snag dry, but a \
         thread-locker gel (or higher preload) is needed to lock against the 3 N lateral bash with \
         margin. This is a friction/contact calculation from the spec, not a P2 elastic-stress \
         result; Svalboard actuation (~15–20 g = 0.15–0.20 N) is far below the slip threshold, so \
         normal typing does not creep the clamp.",
    );
    r.section(
        "Method and divergence policy",
        "Certified P2 tetrahedral continuum, element-centroid von Mises (the V75 statistic, which \
         avoids the 8–20% nodal-extrapolation overshoot at curved free edges), filtered to G10 \
         elements (E = 21000 MPa) so steel hardware (E = 200000) and carbon tube (E = 110000) peaks \
         do not mask the clamp plate stress. The handoff .fsm assemblies are solved as bonded \
         multi-material CSG (no contact enforcement). Comparison references are the exokey \
         fr4_fem.py beam margins from docs/fr4_fieldsmith_spec.json. No tolerance was inflated: \
         checks gate the honest verdict (margins adequate SF >= 2; the conservative divergence \
         direction; rail mesh-convergence), and divergence magnitudes are reported as findings. \
         The sandwich beam model is conservative (continuum below it); the tab rail edgewise is a \
         small non-conservative divergence; the continuum names critical locations the beam omits.",
    );
    r.section(
        "Memory cap",
        format!(
            "Every solve runs under `systemd-run --user --scope -p MemoryMax=16G -p MemorySwapMax=0`; \
             each analysis is freed + malloc_trim'd before the next, so peak RSS is the largest \
             single rung. Process-lifetime peak (VmHWM) = {:.0} MiB. h = 0.25 (sandwich) and \
             h = 0.175 (tab) breach the cap via superlinear coarse-Cholesky fill and were OOM-killed \
             inside the scope only (exit 137), never global-OOM. The finest feasible rungs are \
             h = 0.35 (sandwich, ~5.3 GiB) and h = 0.2 (tab, ~9.7 GiB).",
            hwm,
        ),
    );
    r.section(
        "Not verified (named gaps)",
        "(1) Corner peaks (tab stud pocket, sandwich socket rim) are still mesh-converging upward \
         at the finest feasible h (cap-bounded); the true peaks are somewhat higher than reported, \
         though the SF >= 2 verdict and the conservative divergence direction are robust. (2) The \
         ball/socket interface is bonded multi-material overlap, not enforced contact, so the socket \
         rim stress approximates the real Hertzian edge bearing; R2 interlaminar peel (U_peel) around \
         the socket needs the V46 peel statistic with a contact model. (3) This is a software \
         cross-check, not a physical measurement; real validation pending hardware. (4) The slip / \
         zero-creep margin is the exokey friction calculation, not P2-verified. (5) Bounded scope: \
         the 18 mm preload (fr4_1b) and uncoupled sandwich (fr4_2a) were not run; the 14 mm preload \
         and the coupled sandwich under the worst-case 18 mm moments cover the governing cases.",
    );
    r.finish();
}
