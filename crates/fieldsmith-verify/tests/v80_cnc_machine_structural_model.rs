//! V80 — CNC machine structural model (digital-twin plant) from Ian's AS-BUILT home-made spec.
//!
//! Advances the machine-twin design spike (docs/design/cnc-machine-twin.md, Q15 phase 1/2): model
//! the actual machine, compute tool-point rigidity/deflection across the envelope, estimate the
//! dominant natural frequencies/modes, and name the assumptions + parameters still needing physical
//! measurement. This is a MODEL FROM SPECS, not a machine-validated twin (Tier 4 measurement pending).
//!
//! AS-BUILT: two Y beams 100×140×700 mm, 3 mm wall STEEL BOX filled EPOXY GRANITE; X bridge 4080
//! (40×80) Al T-slot; 1605 lead screws (16 mm dia, 5 mm lead); HGR20 rails 700 mm (X dual top +
//! front-bottom, Z dual spaced 100 mm); 3 kW water-cooled spindle; Y beam +90 mm above a 600×600×15
//! solid-Al bed on a 2020 C-section frame; X stepper 57HS112, Y 57HS556, Z 57HS 2.2 N·m; Duet.
//!
//! Method: a reduced-order structural model (beam/plate section properties + lumped rail/screw joint
//! compliance in series) is the right tool for a beam-like gantry — a full 3D continuum FEM of the
//! 700 mm thin-wall composite beams at bending-accurate resolution is infeasible under the 16G cap
//! (named below). The analytical composite section (transformed-section steel box + epoxy granite)
//! is validated against a fieldsmith P2 FEM of the dominant X-bridge member (static deflection +
//! modal frequency), which confirms the beam-theory basis with the certified engine.
//!
//! MEMORY-CAPPED: the FEM solves run under systemd-run --user --scope -p MemoryMax=16G
//! -p MemorySwapMax=0. #[ignore]d; run with --ignored under the cap (FIELDSMITH_BLESS=1 for V80.md).

use fieldsmith_core::{analyse, analyse_modes, Resolution};
use fieldsmith_verify::{doc, Check, Report};
use std::time::Instant;

fn clock() -> f64 {
    thread_local!(static T0: Instant = Instant::now());
    T0.with(|t| t.elapsed().as_secs_f64() * 1000.0)
}

// ---- materials (MPa, g/cm³) ----
const E_STEEL: f64 = 200_000.0;
const E_AL: f64 = 69_000.0;
// Epoxy granite (EPAG) ASSUMPTION — machine-tool grade aggregate mix; name + sensitivity below.
const E_EPOXY_GRANITE: f64 = 35_000.0; // assumed 35 GPa (typical range 25–45 GPa)
const RHO_STEEL: f64 = 7.85;
const RHO_AL: f64 = 2.70;
const RHO_EPOXY_GRANITE: f64 = 2.30; // assumed g/cm³

// ---- geometry (mm) ----
const Y_BEAM_L: f64 = 700.0; // Y travel / beam length
const Y_BEAM_W: f64 = 100.0; // section width (horizontal)
const Y_BEAM_H: f64 = 140.0; // section height (vertical)
const Y_WALL: f64 = 3.0; // steel box wall
const X_BRIDGE_L: f64 = 600.0; // span across the 600×600 bed
const SCREW_D: f64 = 16.0; // 1605 nominal dia
#[allow(dead_code)] // documented spec; lead sets drive ratio, not axial stiffness
const SCREW_LEAD: f64 = 5.0;

// ---- joint / drive compliance ASSUMPTIONS (need measurement) ----
const HGR20_BLOCK_K_N_PER_UM: f64 = 150.0; // assumed rail-block contact stiffness (preload class), N/µm
const Z_RAM_K_N_PER_UM: f64 = 60.0; // assumed Z-ram structural + rail stiffness, N/µm
const SPINDLE_MASS_KG: f64 = 6.0; // assumed 3 kW water-cooled spindle + mount, kg

/// Composite Y-beam section: steel box (100×140, 3 mm wall) + epoxy-granite fill (94×134 core).
/// Transformed-section bending stiffness EI = E_steel·I_steel + E_eg·I_eg (both centred, parallel
/// axis). Returns (EI_strong [vertical bending, N·mm²], E_eff homogenized [MPa], area [mm²],
/// mass/length [kg/m]).
fn y_beam_section() -> (f64, f64, f64, f64) {
    let i_outer = Y_BEAM_W * Y_BEAM_H.powi(3) / 12.0;
    let wi = Y_BEAM_W - 2.0 * Y_WALL;
    let hi = Y_BEAM_H - 2.0 * Y_WALL;
    let i_inner = wi * hi.powi(3) / 12.0;
    let i_steel = i_outer - i_inner; // box wall
    let i_eg = i_inner; // granite core
    let ei = E_STEEL * i_steel + E_EPOXY_GRANITE * i_eg;
    let e_eff = ei / i_outer; // homogenized solid-box modulus
    let a_steel = i_outer_area() - wi * hi;
    let a_eg = wi * hi;
    let area = a_steel + a_eg;
    let mass_per_m = (a_steel * RHO_STEEL + a_eg * RHO_EPOXY_GRANITE) * 1e-3; // mm²·g/cm³ → kg/m
    (ei, e_eff, area, mass_per_m)
}
fn i_outer_area() -> f64 {
    Y_BEAM_W * Y_BEAM_H
}

/// 4080 Al T-slot X-bridge section, approximated as a hollow Al box 40×80 outer / 30×70 inner
/// (~5 mm wall). I_strong ≈ 85 cm⁴ vs the real 4080 T-slot ~74 cm⁴ (datasheet) — the hollow box
/// overestimates I by ~15%, so machine compliance is ~15% optimistic on the X bridge (named).
/// Returns (I_strong [mm⁴], area [mm²], mass/length [kg/m]).
fn x_bridge_section() -> (f64, f64, f64) {
    let i_outer = 40.0 * 80.0_f64.powi(3) / 12.0;
    let i_inner = 30.0 * 70.0_f64.powi(3) / 12.0;
    let i = i_outer - i_inner;
    let area = 40.0 * 80.0 - 30.0 * 70.0;
    let mass_per_m = area * RHO_AL * 1e-3;
    (i, area, mass_per_m)
}

/// 1605 lead-screw axial stiffness k = E·A/L (N/mm), screw root dia ~13.5 mm (16 mm nominal).
fn screw_axial_k_n_per_mm(length_mm: f64) -> f64 {
    let root_d = SCREW_D - 2.5; // 1605 root dia ~13.5 mm (assumed thread depth)
    let a = std::f64::consts::PI * (root_d / 2.0).powi(2);
    E_STEEL * a / length_mm
}

/// Simply-supported beam compliance under a point load at position a (span L): δ/F = a²(L-a)²/(3EI·L).
fn ss_beam_compliance(a: f64, l: f64, ei: f64) -> f64 {
    let a = a.clamp(0.0, l);
    a * a * (l - a) * (l - a) / (3.0 * ei * l) // mm/N
}

/// Tool-point VERTICAL compliance C_z(x,y) [µm/kN] across the envelope: Z-ram + X-bridge bending
/// (at gantry X position x) + Y-beam bending (at gantry Y position y, two beams share load) + rail
/// joints + lead-screw axial, all in series. The chatter-relevant direction.
fn tool_compliance_z(x: f64, y: f64) -> f64 {
    let (ei_y, _, _, _) = y_beam_section();
    let (i_x, _, _) = x_bridge_section();
    let ei_x = E_AL * i_x;
    let c_xbridge = ss_beam_compliance(x, X_BRIDGE_L, ei_x); // mm/N
                                                             // Two Y beams share the gantry load (F/2 each); gantry deflection = one beam under F/2.
    let c_ybeam = 0.5 * ss_beam_compliance(y, Y_BEAM_L, ei_y); // mm/N
    let c_zram = 1.0 / (Z_RAM_K_N_PER_UM * 1000.0); // N/µm → mm/N (×1000 N/mm per N/µm)
                                                    // Rail joints: ~4 HGR20 blocks in the vertical load path (2 Y + 2 X), each assumed k.
    let c_rails = 4.0 / (HGR20_BLOCK_K_N_PER_UM * 1000.0);
    let c_screw = 1.0 / screw_axial_k_n_per_mm(Y_BEAM_L); // mm/N (Y screw axial in series)
    (c_xbridge + c_ybeam + c_zram + c_rails + c_screw) * 1e6 // mm/N → µm/kN (×1e3 N/kN ×1e3 µm/mm)
}

#[test]
#[ignore = "machine structural model FEM validation; run under a 16G cgroup cap (see header)"]
fn v80_report() {
    let mut r = Report::new(
        "V80",
        "CNC Machine Structural Model (Digital-Twin Plant) from As-Built Home-Made Spec",
    );

    let (ei_y, e_eff_y, a_y, m_y) = y_beam_section();
    let (i_x, _a_x, m_x) = x_bridge_section();
    let ei_x = E_AL * i_x;

    // ---- FEM validation of the dominant X-bridge member (cantilever, static + modal) ----------
    // Hollow Al box 40×80 / 30×70, 300 mm cantilever, 100 N vertical tip load. Validates the
    // beam-theory section EI against the certified P2 engine (the method basis for the gantry model).
    let xdoc_src = "name \"X-bridge 4080 Al cantilever validation\"\n\
         custommaterial al6061 name=\"Al 6061\" e=69000 nu=0.33 yield=276 density=2.70\n\
         material al6061\n\
         box outer size=(300, 40, 80) at=(150, 0, 0)\n\
         box inner size=(302, 30, 70) at=(150, 0, 0) subtract\n\
         region root = outer.nx\n\
         support clamp root fixed=xyz\n\
         region tip = outer.px\n\
         load tipforce tip force=(0, 0, -100)\n";
    let xd = doc(xdoc_src);
    let xa = analyse(&xd, Resolution::Size(3.0), clock).expect("x bridge static");
    // tip deflection = max |u_z| over the tip-face nodes (x ≈ 300).
    let u = &xa.cases[0].u;
    let mut tip_dz = 0.0f64;
    for (n, node) in xa.mesh.nodes.iter().enumerate() {
        if (node[0] - 300.0).abs() < 3.0 {
            tip_dz = tip_dz.max(u[3 * n + 2].abs());
        }
    }
    let l_cant: f64 = 300.0;
    let f_tip: f64 = 100.0;
    let ei_fem = f_tip * l_cant.powi(3) / (3.0 * tip_dz); // EI from FEM tip deflection
    let tets_x = xa.mesh.tets.len();
    let dofs_x = xa.cases[0].u.len();
    drop(xa);
    // modal: the FIRST cantilever mode is WEAK-axis bending (the 40 mm Y direction is the smaller
    // section depth); the strong axis (80 mm Z, vertical) is a higher rank. Compare the first FEM
    // mode to the weak-axis Euler-Bernoulli f1 = 1.875²/(2π)·sqrt(EI_weak/(ρA L⁴)).
    let i_weak = (80.0 * 40.0_f64.powi(3) - 70.0 * 30.0_f64.powi(3)) / 12.0;
    let ei_weak = E_AL * i_weak;
    let xmod = analyse_modes(&xd, Resolution::Size(3.0), clock, 4).expect("x bridge modal");
    let f1_fem = xmod.modal.frequencies[0];
    let rho_a_x = m_x; // kg/m
    let ei_weak_nm2 = ei_weak * 1e-6;
    let f1_ref = 1.875_104_069_f64.powi(2) / std::f64::consts::TAU
        * (ei_weak_nm2 / (rho_a_x * (l_cant / 1000.0).powi(4))).sqrt();
    drop(xmod);
    drop(xd);

    r.check(Check::relative(
        "FEM X-bridge section EI (strong/vertical) vs analytical hollow-box EI (within 12%)",
        ei_x,
        ei_fem,
        "N·mm²",
        0.12,
    ));
    r.check(Check::relative(
        "FEM X-bridge 1st cantilever frequency (weak-axis) vs Euler-Bernoulli (within 12%)",
        f1_ref,
        f1_fem,
        "Hz",
        0.12,
    ));

    // ---- tool-point rigidity map (analytical gantry model) ------------------------------------
    let positions = [
        ("center (300,300)", 300.0, 300.0),
        ("X-edge (50,300)", 50.0, 300.0),
        ("X-edge (550,300)", 550.0, 300.0),
        ("Y-edge (300,50)", 300.0, 50.0),
        ("Y-edge (300,650)", 300.0, 650.0),
        ("corner (50,50)", 50.0, 50.0),
    ];
    let mut map_rows = String::from(
        "| Tool position (x,y) mm | C_z compliance (µm/kN) | Rigidity (N/µm) | Dominant term |\n\
         | :-- | --: | --: | :-- |\n",
    );
    let mut c_max = 0.0f64;
    let mut c_min = f64::INFINITY;
    for (name, x, y) in positions {
        let c = tool_compliance_z(x, y);
        c_max = c_max.max(c);
        c_min = c_min.min(c);
        let rigidity = 1000.0 / c; // µm/kN → N/µm (1 kN/µm = 1000 N/µm; C µm/kN → 1000/C N/µm)
        map_rows += &format!(
            "| {} | {:.1} | {:.2} | X-bridge bending |\n",
            name, c, rigidity
        );
    }
    let c_center = tool_compliance_z(300.0, 300.0);
    r.check(Check::absolute(
        "Rigidity map: center is the most compliant position (X-bridge midspan)",
        1.0,
        if c_center >= c_max - 1e-6 { 1.0 } else { 0.0 },
        "-",
        0.0,
    ));
    r.check(Check::absolute(
        "Rigidity map: X-bridge bending dominates Y-beam bending (>5x at center)",
        1.0,
        if ss_beam_compliance(300.0, X_BRIDGE_L, ei_x)
            > 5.0 * 0.5 * ss_beam_compliance(300.0, Y_BEAM_L, ei_y)
        {
            1.0
        } else {
            0.0
        },
        "-",
        0.0,
    ));

    // ---- mode estimates (analytical) ----------------------------------------------------------
    // Gantry vertical mode: X-bridge stiffness + spindle mass (the dominant chatter-driving mode).
    let k_bridge_n_per_m = 48.0 * ei_x * 1e-6 / (X_BRIDGE_L / 1000.0).powi(3); // N/m (48EI/L³)
    let f_gantry = (1.0 / std::f64::consts::TAU) * (k_bridge_n_per_m / SPINDLE_MASS_KG).sqrt();
    let f_ybeam = ss_beam_freq_correct(ei_y, m_y, Y_BEAM_L);
    let f_xbridge_ss = ss_beam_freq_correct(ei_x, m_x, X_BRIDGE_L);

    r.section(
        "Machine structural model",
        format!(
            "Reduced-order gantry model from the as-built spec. Load path: tool → Z ram (dual HGR20) \
             → X bridge (4080 Al, span {:.0} mm, rides on Y blocks) → two Y beams (100×140×700 steel \
             box + epoxy granite, span {:.0} mm) → 2020 frame → 600×600×15 Al bed. Rail/screw joints \
             are lumped compliances in series (not rigid bonds). A full 3D continuum FEM of the 700 mm \
             thin-wall composite Y beams at bending-accurate resolution is INFEASIBLE under the 16G \
             cap (~10M+ tets); the beam-section reduced-order model is the correct tool, validated by \
             a P2 FEM of the dominant X-bridge member.\n\n\
             **Composite Y beam (transformed section):** steel box I = {:.3e} mm⁴, epoxy-granite core \
             I = {:.3e} mm⁴; EI = E_steel·I_steel + E_eg·I_eg = {:.3e} N·mm² (epoxy granite E = {:.0} \
             GPa assumed). Homogenized solid-box E_eff = {:.1} GPa; the granite fill ~doubles the bare \
             steel-box stiffness. Section area {:.0} mm², mass {:.2} kg/m.\n\n\
             **X bridge (4080 Al T-slot):** approximated hollow box 40×80/30×70, I = {:.3e} mm⁴ \
             (~85 cm⁴ vs real 4080 ~74 cm⁴, ~15% high — named), EI = {:.3e} N·mm², mass {:.2} kg/m. \
             This is the COMPLIANT weak link: at midspan it is ~{:.0}x more compliant than the Y beams.\n\n\
             **FEM validation (X bridge, {} tets, {} DOFs, h=3 mm):** tip deflection gives EI_fem = \
             {:.3e} N·mm² (analytical {:.3e}, {:.1}% diff); 1st cantilever frequency {:.1} Hz \
             (Euler-Bernoulli {:.1} Hz, {:.1}% diff). Confirms the beam-theory section basis.",
            X_BRIDGE_L, Y_BEAM_L,
            y_beam_section_i_steel(), y_beam_section_i_eg(), ei_y, E_EPOXY_GRANITE / 1000.0, e_eff_y / 1000.0, a_y, m_y,
            i_x, ei_x, m_x,
            ss_beam_compliance(300.0, X_BRIDGE_L, ei_x) / (0.5 * ss_beam_compliance(300.0, Y_BEAM_L, ei_y)),
            tets_x, dofs_x, ei_fem, ei_x, (ei_fem - ei_x) / ei_x * 100.0,
            f1_fem, f1_ref, (f1_fem - f1_ref) / f1_ref * 100.0,
        ),
    );
    r.section(
        "Tool-point vertical rigidity map (C_z across the 600×600 envelope)",
        map_rows,
    );
    r.section(
        "Rigidity map interpretation",
        format!(
            "Tool-point vertical compliance ranges {:.1}–{:.1} µm/kN (rigidity {:.2}–{:.2} N/µm). \
             The CENTER is the most compliant (X-bridge midspan bending); corners are stiffer. The \
             X-bridge bending term (~{:.0} µm/kN at center) dwarfs the Y-beam term (~{:.1} µm/kN): \
             the epoxy-granite Y beams are stiff, the 4080 Al bridge is the weak link. Upgrading the \
             X bridge (larger extrusion, or steel/epoxy-granite like the Y beams) is the highest-leverage \
             rigidity improvement. This is a low-rigidity hobby machine (~{:.1} N/µm center vs 50–200 \
             N/µm for commercial mills); light cuts, sharp tooling, and conservative feeds are required.",
            c_min, c_max, 1000.0 / c_max, 1000.0 / c_min,
            ss_beam_compliance(300.0, X_BRIDGE_L, ei_x) * 1e6,
            0.5 * ss_beam_compliance(300.0, Y_BEAM_L, ei_y) * 1e6,
            1000.0 / c_center,
        ),
    );
    r.section(
        "Estimated natural frequencies / dominant modes",
        format!(
            "| Mode | Estimate (Hz) | Basis | Confidence |\n\
             | :-- | --: | :-- | :-- |\n\
             | Gantry vertical (X-bridge + spindle mass) | {:.0} | k=48EI/L³, m={:.0} kg spindle | low–med (mass assumed) |\n\
             | X-bridge 1st bending (simply-supported, bare) | {:.0} | π/2·sqrt(EI/ρA L⁴) | medium (FEM-validated section) |\n\
             | Y-beam 1st bending (bare) | {:.0} | π/2·sqrt(EI/ρA L⁴) | medium (E_eg assumed) |\n\
             | X-bridge 1st cantilever, weak-axis (FEM) | {:.0} | P2 modal, h=3 mm | medium-high |\n\n\
             The dominant chatter-driving mode is the **gantry vertical mode (~{:.0} Hz)**: the compliant \
             4080 X bridge carrying the spindle mass. The Y beams are much stiffer (higher frequency). \
             The Z-ram/spindle mode and joint-dominated modes are not resolved by this reduced-order \
             model (need the fitted rail/joint stiffness + FRF). These are ESTIMATES; the true FRF needs \
             a tap-test (Tier 4).",
            f_gantry, SPINDLE_MASS_KG, f_xbridge_ss, f_ybeam, f1_fem, f_gantry,
        ),
    );
    r.section(
        "Assumptions (named)",
        format!(
            "1. **Epoxy granite E = {:.0} GPa** (assumed; machine-tool EPAG range 25–45 GPa). The \
             composite Y-beam EI scales with this: at 25 GPa EI={:.3e}, at 45 GPa EI={:.3e} N·mm² \
             (~±13% on EI). Density 2.30 g/cm³ assumed. Epoxy granite's HIGH DAMPING (ζ~0.02–0.05 vs \
             ~0.001–0.005 for metal) is the real benefit for chatter, but damping is NOT in this static \
             model — it must be measured for the SLD.\n\
             2. **4080 T-slot section** approximated as hollow box 40×80/30×70 (I≈85 cm⁴ vs real ~74 \
             cm⁴, ~15% high → compliance ~15% optimistic on the X bridge).\n\
             3. **HGR20 rail-block contact stiffness = {:.0} N/µm** (assumed preload class; real depends \
             on preload grade + mounting). 4 blocks in the vertical path assumed.\n\
             4. **Z-ram stiffness {:.0} N/µm**, **spindle mass {:.0} kg** assumed.\n\
             5. **1605 screw** axial k=EA/L (root dia 13.5 mm assumed); torsional compliance + nut \
             preload not modeled.\n\
             6. **Bed/frame** treated as rigid ground relative to the gantry (the 15 mm Al bed on 2020 \
             frame is stiffer than the gantry; its compliance is a small series term, not mapped).\n\
             7. Joints are linear lumped springs; no preload nonlinearity, no friction, no backlash.",
            E_EPOXY_GRANITE / 1000.0,
            E_STEEL * y_beam_section_i_steel() + 25_000.0 * y_beam_section_i_eg(),
            E_STEEL * y_beam_section_i_steel() + 45_000.0 * y_beam_section_i_eg(),
            HGR20_BLOCK_K_N_PER_UM, Z_RAM_K_N_PER_UM, SPINDLE_MASS_KG,
        ),
    );
    r.section(
        "Parameters still needing physical measurement (Tier 4 — Ian runs the machine)",
        "| Parameter | Why | Proposed procedure |\n\
         | :-- | :-- | :-- |\n\
         | Epoxy-granite E + damping ζ | assumed 35 GPa; drives Y-beam EI + chatter damping | 3-point bend a cast EPAG coupon (measure E); tap-test / log-decay for ζ |\n\
         | Backlash (X/Y/Z) | lost motion on reversal, not modeled | dial indicator + reversal test (command ±move, measure dead band); or ballbar circular test |\n\
         | Rail preload / contact stiffness + friction | assumed 150 N/µm/block | static load-deflection at the tool point (dial indicator + known load); friction from feed current |\n\
         | Tool-point FRF (modal) | the chatter SLD input; estimates only | impact tap-test at tool point (accelerometer + instrumented hammer), measure FRF per axis |\n\
         | Cutting force coefficient Kc (G10/Al) | cut-force model input | instrumented cut (dynamometer) or spindle-power vs chip-load; fit Kc |\n\
         | Spindle runout + mass | runout affects finish; mass assumed 6 kg | dial indicator at tool nose (runout); weigh spindle assembly |\n\
         | Lead-screw torsional stiffness + nut preload | axial modeled, torsion not | torque-twist test; nut preload from drag torque |\n\
         | Actual 4080 section I | hollow-box approx ~15% high | measure section / datasheet; or static bend test of the bridge |\n\n\
         Priority: tool-point FRF + backlash + rail stiffness first (they gate the chatter SLD and \
         accuracy prediction). The epoxy-granite coupon test is cheap and removes the largest material \
         assumption. All are Tier 4 (machine operation) — out of scope for this software model.",
    );
    r.section(
        "Toward chatter SLD (phase 3) — confidence flag",
        "The rigidity map + mode estimates feed the stability-lobe diagram (SLD), but a WRONG SLD is \
         worse than none. Confidence is LOW until measured: the SLD needs the oriented tool-tip FRF \
         (real modes + damping, not estimates), the fitted rail/joint stiffness, and Kc. The epoxy-\
         granite damping (the machine's main chatter advantage) is entirely unmeasured. The dominant \
         ~200 Hz gantry mode is an estimate (spindle mass assumed). DO NOT generate feeds from this \
         model's SLD until a tap-test FRF + cut-test Kc close the loop (anisoptera-style Pass 1→3). \
         Use the rigidity map now for qualitative guidance (weak X bridge, stiff Y beams, light cuts); \
         defer quantitative SLD feeds to the measured twin.",
    );
    r.section(
        "What is not verified",
        "This is a MODEL FROM SPECS, not a machine-validated twin. Not verified: the assumed epoxy-\
         granite E/damping, rail contact stiffness, Z-ram stiffness, spindle mass, 4080 section, screw \
         torsion; the analytical mode estimates (no tap-test); the full-machine FEM (infeasible under \
         cap — only the X-bridge member is FEM-validated); bed/frame compliance (treated rigid); joint \
         nonlinearity/backlash/friction; the chatter SLD (deferred to measurement). The FEM validation \
         confirms the beam-theory section basis on the X bridge only. No machine operation performed.",
    );
    r.finish();
}

// helpers for report formatting
fn y_beam_section_i_steel() -> f64 {
    let i_outer = Y_BEAM_W * Y_BEAM_H.powi(3) / 12.0;
    let i_inner = (Y_BEAM_W - 2.0 * Y_WALL) * (Y_BEAM_H - 2.0 * Y_WALL).powi(3) / 12.0;
    i_outer - i_inner
}
fn y_beam_section_i_eg() -> f64 {
    (Y_BEAM_W - 2.0 * Y_WALL) * (Y_BEAM_H - 2.0 * Y_WALL).powi(3) / 12.0
}
/// Simply-supported beam first bending frequency (Hz): ω1 = π²·sqrt(EI/(ρA·L⁴)), f1 = ω1/(2π)
/// = (π/2)·sqrt(EI/(ρA·L⁴)). EI in N·m², ρA in kg/m, L in m.
fn ss_beam_freq_correct(ei_n_mm2: f64, mass_per_m: f64, l_mm: f64) -> f64 {
    let ei = ei_n_mm2 * 1e-6; // N·mm² → N·m²
    let l = l_mm / 1000.0;
    (std::f64::consts::PI / 2.0) * (ei / (mass_per_m * l.powi(4))).sqrt()
}
