# CNC machine-simulation architecture — a Duet digital twin for physics-coupled fabrication

Status: **bounded design spike** (not implementation). Feasibility seed:
`crates/fieldsmith-verify/examples/machinesim_duet_feasibility.rs` (geometric envelope/reach/feed
verification of the exokey §4.2 clamp toolpath against a Duet plant model — runs, 9/9 checks pass).

## 1. Scope decision and the creep boundary

Ian's agreed scope: fieldsmith owns **physics-coupled, machine-specific fabrication** and **machine
digital-twin simulation**. It does **not** become general-purpose CAM. The differentiator is the
closed loop no standalone CAM tool has:

```
design (.fsm) → FEM (stress/deflection) → machine-aware toolpath → cut → measure → re-fit plant
```

The machine simulation is the novel core. General 3D CAM is delegated to established tools via the
existing STEP/STL export.

| Capability | fieldsmith owns | delegates (via STEP/STL) |
| :-- | :-- | :-- |
| Machine plant model + empirical fit | yes (the twin) | — |
| Toolpath verification against the actual machine (envelope/reach/collision/feed/chatter) | yes (applies to any G-code, incl. delegated) | — |
| FEM-coupled deflection / chatter / finish prediction | yes (uses the multiphysics engine) | — |
| Focused 2.5D plate/profile toolpath (exokey clamp plates) | yes (build on `generate_fr4_gcode.py`) | — |
| Duet G-code post (RepRapFirmware dialect) | yes | — |
| General 3D surfacing, adaptive clearing, rest machining, multi-axis, tool-library mgmt | no | Fusion 360 / FreeCAD Path / Estlcam / Kiri:Moto |

The boundary is clean: fieldsmith generates focused 2.5D prismatic/plate paths itself; for general
3D it exports STEP/STL and **imports + verifies** the external G-code against the machine twin. The
twin + verification + FEM-coupling is sovereign regardless of where the toolpath came from. This is
the anti-creep rule: never grow a general 3D CAM engine; grow the machine physics + verification.

## 2. Architecture (layers)

Proposed crate `fieldsmith-machine` (seed types already in the feasibility example), depending on
`fieldsmith-solve` (FEM/modal) and `fieldsmith-doc` (.fsm). Five layers:

1. **Machine plant** (`MachinePlant`): the Duet as a fitted plant — kinematics, work envelope, axis
   dynamics + structural rigidity + backlash + damping, spindle, tool. Datasheet-known parameters
   plus empirically-fitted closure parameters (mirrors anisoptera's fitted aircraft plant).
2. **Toolpath** (`Toolpath`): G-code parse (RepRapFirmware dialect) into moves; the focused 2.5D
   generator produces it, or external CAM G-code is imported.
3. **Verification** (`verify`): envelope/reach/collision, feed/accel limits, Z/clearance, tool match,
   rigidity-aware feed margin, chatter stability margin. Geometric core is the feasibility proof.
4. **FEM-coupled prediction** (`predict`): cut-force model → machine + workpiece deflection → chatter
   stability lobes → predicted accuracy / surface finish → feed optimization. Uses `fieldsmith-solve`.
5. **Empirical closure** (`fit`): simulate a cut → measure (probe heightmap / test-cut metrology) →
   fit the plant's closure parameters → re-simulate. Pass 0 (datasheet) → Pass 1 → 2 → 3, like
   anisoptera's sim-to-real passes, with a machine-readable metrics file + a sim-to-real report.

## 3. Machine plant data model (the fitted plant)

JSON-serializable, mirroring `anisoptera/sim/models/anisoptera_lr4.json` (physical params + fitted
dynamics + per-axis asymmetry + a fit-pass tag). Rust seed (in the feasibility example):

```rust
struct MachinePlant {
    name, firmware, kinematics,         // "Duet 2 WiFi", "RepRapFirmware 3.6", "Cartesian gantry"
    axes: [Axis; 3],                    // X, Y, Z
    spindle: Spindle, tool: Tool,
    z_probe_puck_mm, z_safe_mm,
    fit_pass: u32,                      // 0 = datasheet/analytical; 1..n = empirical closure
}
struct Axis {
    name, min_mm, max_mm,               // travel envelope (config.g M208)
    feed_max_mm_min, rapid_max_mm_min,  // dynamics (config.g M203/M566)
    stiffness_n_per_mm,                 // FITTED: structural rigidity (frame+gantry+ballscrew)
    backlash_mm,                        // FITTED: reversal lost motion
    damping_ratio,                      // FITTED: modal damping (chatter FRF)
}
struct Spindle { rpm_max, power_kw, runout_um /* FITTED */ }
struct Tool { diameter_mm, flutes, material }
```

**Datasheet vs measured parameters** (the empirical-closure split):

| Parameter | Source | Notes |
| :-- | :-- | :-- |
| Envelope X/Y/Z travel | datasheet (`config.g` M208) | Duet 450 × 320 × 100 mm |
| Feed/rapid/accel limits | datasheet (M203/M566) | exokey verified: XY 420, plunge 110, helix 260, rapid 2200 mm/min |
| Spindle power/RPM range | datasheet | HTCNC 4.0KWS1 VFD, 4 kW, ~24000 RPM max; job runs 14000 |
| Z touch-puck height | measured once | 18.95 mm probe puck |
| Axis stiffness N/mm | **FITTED** | datasheet unavailable for a hobby gantry; fit from cut-deflection tests |
| Backlash mm | **FITTED** | measure reversal lost motion (dial indicator / probe) |
| Modal damping / FRF | **FITTED** | tap-test or cut-test identification; feeds chatter SLD |
| Spindle runout µm | **FITTED** | measure tool-tip runout |
| Cutting energy Kc (G10/Al) | **FITTED** | specific cutting energy from cut-force / power measurement |

The Duet is a **low-rigidity hobby gantry** — rigidity/backlash/chatter dominate accuracy, so the
fitted closure parameters are where the value is, not the datasheet envelope. The wet bath
(submerged 2–3 mm) changes cooling/chip evacuation and must be a plant flag affecting the cut model.

## 4. Toolpath verification against the actual machine

`verify(plant, toolpath, stock)` returns a `VerificationReport` of checks. The feasibility proof
implements the geometric core (9 checks, all pass on the exokey clamp Op-1):

- Envelope/reach per axis (tool-center bounds within travel).
- Tool reach + contour sweep (center within travel; contour milling sweeps ±tool radius beyond the
  part edge — a stock-placement margin constraint, not a toolpath error).
- Cutting feed ≤ axis max; rapid ≤ axis max.
- Z cuts through stock; safe-Z clearance reached; spindle RPM within range.

The implementation adds: collision check (tool/holder vs stock/fixtures/clamps, swept-volume),
rigidity-aware feed margin (reduce feed where predicted deflection exceeds tolerance), and chatter
stability margin (depth-of-cut/RPM inside the stable lobe). Verification applies equally to
fieldsmith-generated and delegated-CAM G-code — it is the sovereign gate before any cut.

## 5. FEM-coupled prediction (the unique value)

Standalone CAM has no physics coupling. fieldsmith's multiphysics engine gives:

1. **Cut-force model.** Chip load (feed/tooth × radial/axial engagement) × specific cutting energy
   Kc(material) → instantaneous Fx, Fy, Fz at the tool tip. Kc(G10) and Kc(Al) are fitted closure
   parameters. The 2.5D clamp job (helical sockets, pocket milling, profile contours) has known
   engagement per move, so the force is computable per move.
2. **Machine deflection.** Tool-tip displacement under cut force. Reduced-order: `δ = F / k_machine`
   with `k_machine` the fitted axis stiffness; refined by a FEM model of the gantry/spindle structure
   (fieldsmith structural solve) giving the directional compliance matrix. Predicts positional
   accuracy error vs the programmed path.
3. **Chatter stability lobes (SLD).** Regenerative chatter theory (Tlusty/Altintas): the oriented
   tool-tip FRF (frequency response function) from a **fieldsmith modal analysis** of the machine
   structure + fitted damping → stability lobes (stable depth-of-cut vs spindle RPM). The job's
   14000 RPM / 2 mm tool / G10 engagement is checked against the SLD; feeds/depth optimized to stay
   in a stable lobe. This is the headline capability standalone CAM lacks.
4. **Workpiece deflection.** The clamp plate (thin 2 mm G10) under cut force via the existing
   `analyse` — thin-plate deflection affects accuracy and is coupled to the machine deflection.
5. **Prediction output.** `Prediction { deflection_mm, chatter_margin, surface_finish_Ra,
   accuracy_error }` → feed/depth optimization that respects both accuracy and stability.

The machine FRF + workpiece FEM share the same solver infrastructure fieldsmith already ships
(structural + modal). The novelty is applying it to the machine tool itself, fitted to the real Duet.

## 6. Integration with the design → FEM → toolpath loop

```
.fsm validated geometry (V77 clamp)
   → focused 2.5D toolpath (build on exokey generate_fr4_gcode.py / fr4_cnc.py)
   → machine-aware verification + FEM-coupled feed optimization (fieldsmith-machine)
   → Duet G-code post (RepRapFirmware dialect, wet-bath, single-tool)
   → cut → probe/metrology → re-fit plant (empirical closure)
```

The exokey generator already back-simulates a 2.5D heightmap + feature metrology
(`simulate_heightmap`, `verify_fr4_gcode`: socket/M3/pocket/slot/tab checks). fieldsmith-machine
**builds on** that geometric back-sim and adds the physics layer (deflection/chatter/finish) it lacks.
The focused export is 2.5D plate/profile (the clamp plates); general 3D goes out via STEP/STL to
external CAM and the resulting G-code comes back through the same verification gate.

## 7. Empirical closure loop (mirror anisoptera)

anisoptera fitted its aircraft plant in passes (Pass 1 analytical → Pass 2 normalization-corrected →
Pass 3 fitted), validated by a closed-loop sim-to-real report + machine-readable metrics
(`sim_to_real_metrics.json`). The Duet twin mirrors this:

- **Pass 0 (this spike):** datasheet/analytical plant; geometric verification only.
- **Pass 1:** cut a test feature, probe the heightmap / measure metrology, fit stiffness + backlash
  from the deflection/reversal residual; fit Kc from spindle power / cut force.
- **Pass 2:** tap-test or cut-test the tool-tip FRF, fit damping, build the SLD; correct structural
  gaps the way anisoptera Pass 2 exposed the slew-limiter / normalization gaps.
- **Pass 3:** closed-loop validate predicted vs measured accuracy/finish across the clamp job; emit a
  `machine_sim_to_real_metrics.json` + report. Re-fit on machine changes (tool wear, belt tension).

Measurement is **Tier 4 (Ian, machine operation)** — out of scope for this software spike; the fitted
parameters are placeholders (`NaN`) until measured.

## 8. Feasibility result (this spike)

`machinesim_duet_feasibility.rs` models the Duet datasheet plant and verifies the exokey §4.2 clamp
Op-1 toolpath (37336 moves, 14000 RPM). It reproduces the exokey manifest bounds exactly
(X 0–176.8, Y 0–160, Z −2.15–15 mm) and passes 9/9 geometric checks: envelope/reach (X/Y/Z), tool
reach + contour sweep, cut feed ≤ 420, rapid ≤ 2200, Z through 2 mm stock, spindle ≤ 24000 RPM,
safe-Z reached. This proves the machine-model + toolpath-verification core works on the real clamp
toolpath. The FEM-coupled physics layer is stubbed (clearly marked not-implemented).

## 9. Effort estimate (implementation, after this spike)

| Phase | Scope | Estimate |
| :-- | :-- | :-- |
| 1 | Machine plant data model + G-code parser + envelope/reach/collision verification (the seed, hardened) | 1–2 wk |
| 2 | Rigidity-aware feed optimization + lumped deflection model + cut-force model | 1–2 wk |
| 3 | FEM machine modal FRF + chatter SLD + workpiece deflection coupling | 3–4 wk |
| 4 | Empirical closure loop (measure → fit → re-sim; needs Tier-4 machine data) | 2–3 wk |
| 5 | Duet G-code post + workbench/UI integration + general-CAM import gate | 2 wk |
| **Total** | full physics-coupled machine twin | **~9–13 wk** |

The verification core (phase 1) is independently useful and is the feasibility seed; value accrues
before the full chatter model lands. Phase 4 is gated on Ian's machine measurements (Tier 4).

## 10. Risks

- **Parameter identification needs the physical machine** (Tier 4). No machine ops in this spike;
  rigidity/backlash/FRF/Kc are placeholders. The twin is only as good as the fit (anisoptera needed
  3 passes and exposed structural gaps).
- **Low-rigidity hobby gantry:** deflection/chatter may dominate; the model must capture the soft
  structure honestly or predictions mislead. A wrong SLD is worse than none.
- **Chatter FRF accuracy** is hard (boundary conditions, tool-holder joint damping); tap-test +
  cut-test identification needed, not just FEM.
- **Wet-bath machining** changes cutting mechanics/cooling; the cut model must account for submersion.
- **Creep into general CAM:** the boundary (§1) must hold; the temptation to add 3D surfacing is the
  feature-creep failure mode. Keep delegating general 3D via STEP/STL.
- **G-code dialect coverage:** RepRapFirmware specifics (G10 work offsets, M3/M5 spindle, G54,
  coordinate systems) need correct parsing; the seed handles the exokey subset, not all RRF.

## 11. What is not verified

- The fitted rigidity/backlash/damping/runout/Kc parameters (no machine measurement, Tier 4).
- The FEM-coupled deflection/chatter/finish prediction (design only; stubbed in the proof).
- The empirical closure loop (needs a real cut + measure + fit).
- The feasibility proof verifies geometry only (envelope/reach/feed/Z/tool), not physics, not
  collision against fixtures, not arcs (G2/G3 absent from this 2.5D job).
- General-CAM import path (STEP/STL export exists; the import-and-verify gate is design).
- This is a software design spike, not a machine-validated digital twin.

## 12. Deflection compensation (Q16) — architecture + feasibility proof

The machine twin's payoff: predict deformation and compensate the cut. The error budget splits by
timescale/predictability — the dominant errors (tool deflection, machine compliance, thermal drift)
are predictable/repeatable and thus compensable; chatter is dynamic/unstable and must be AVOIDED
(SLD), not corrected.

**Three nested loops (by speed):**
1. **Pre-compensation (per toolpath, model-based):** predict deflection at each G-code point from the
   V80 compliance map (position-dependent gantry sag) + tool-cantilever model (cut force × tool
   compliance), offset the path by the inverse prediction. No sensors needed beyond a calibrated
   model; a finish/spring pass mops up the residual. Biggest win (tool deflection is repeatable).
2. **Thermal loop (seconds–minutes, thermistors):** spindle/gantry/bed/screw temperatures → empirical
   thermal-error model → live work-offset update (`G10 L2`). Thermal time constants are minutes, so
   the Duet keeps up. Kills the bed-scale drift (~69 µm/5 °C over 600 mm Al).
3. **Deflection closure (capacitance probe):** measure actual spindle deflection vs prediction against
   a thermally-stable carbon-fiber reference (near-zero CTE); correct the model. The rotating tool tip
   can't be capacitance-sensed directly, so the dominant tool term stays model-based; the probe
   validates the machine/spindle part. The reference frame must be independently supported/stiffer
   than the machine (the real engineering, not the sensor).

**The hard limit — the Duet can't do dynamic correction.** RepRapFirmware applies slow work-offset
updates (G10, fine for thermal/quasi-static) but has NO kHz external position-override loop. A
capacitance sensor's kHz bandwidth is unused unless a fast actuator (piezo tool holder) + real-time
controller is added. On this Duet: compensate slow drift + repeatable deflection; avoid chatter.

**Feasibility proof (cheapest-first, no hardware):**
`examples/machinesim_compensation_feasibility.rs` runs the pre-compensation math on the real exokey
clamp Op-1 toolpath (37336 moves). It models a "true" plant vs a deliberately miscalibrated
compensation model (Kc −15%, epoxy-granite E −14%, tool E −10%, rail −10%) so the residual emerges
from the mismatch (not circular). Result: predicted vertical error **uncompensated RMS 27.5 µm
(max 44.6) → compensated RMS 1.7 µm (max 2.9), ~94% reduction**; helps most at the high-deflection
full-depth contour points. Writes pre-compensated G-code (offset Z by −predicted deflection).

**Residual floor (not removed by pre-compensation):** Duet microstep ~1.5 µm (1605 lead 5 mm / 200
steps / 16 microsteps); backlash unmeasured (~10–50 µm typical hobby screw, RRF `M425` compensates
once measured); the ~1.7 µm compensated RMS is the model-error residual. Real achievable compensated
tolerance is backlash-floor-limited unless `M425` + better calibration. Plausible gain ±0.05 mm →
±0.01–0.02 mm (toward ±0.005–0.01 mm with careful calibration).

**Proof assumptions / not verified:** simulation only (no machine cut); Kc=900 MPa, epoxy-granite
E=35 GPa, tool E=600 GPa / 2 mm / 10 mm stickout, rail 150 N/µm all assumed; simplified per-move
engagement (real needs the stock model); Z-only compensation (V80 mapped C_z; X/Y not mapped);
thermal + chatter not compensated here (separate loops). The dial-indicator test cut + thermistors
(Ian's hardware, Tier 4) calibrate/validate the model next.

## 13. Implemented feature: Machine Twin workbench + deep links (Ian's binding requirement)

The V80/Q17 proofs are abstracted into a REUSABLE feature (not one-off scripts): a machine model +
compensation engine, a visual setup + post-processing workbench, and short clickable deep links so
Ian opens a link and SEES the model + results to validate with his physical intuition.

**Engine (reusable, `crates/fieldsmith-solve/src/machine.rs`):** `MachinePlant` (serde JSON — ANY
spec: beam `Section` solid/hollow/composite-box + materials, rails/screws/spindle, envelope) →
position-dependent directional compliance `compliance_z/x/y_um_per_n(x,y)` (strong- and weak-axis
section inertia), `compliance_map_axis(nx,ny,axis)` color-map grids, `modes()` estimates.
`compensate(plant, tool, cutting, gcode, model_error_frac, nx, ny, thermal)` splits the cut force
Fx:Fy:Fz (0.5:0.3:0.7, a named assumption) → per-axis deflection vector + thermal drift
(`thermal_offset_um`, the lumped α·L·ΔT law from a `ThermalState` of simulated thermistors) →
pre-compensated G-code offset in X/Y/Z + residual stats + loop status. `duet_home_made()` is Ian's
as-built spec as ONE instance; any other machine loads from JSON. Unit tests verify the V80 center
compliance (~0.147 µm/N), X/Y position-dependence, compensation error reduction, and the ~69 µm/5 °C
thermal drift over 600 mm Al (a perfect model compensates it to ~0).

**WASM:** `machineTwinDefaultPlant()` + `solveMachineTwin(plantJson, toolJson, cuttingJson, gcode,
modelError, nx, ny, thermalJson)` (`crates/fieldsmith-wasm/src/lib.rs`; empty `thermalJson` = no
thermal loop); TS wrappers + types in `web/src/doc/wasm.ts`.

**Gate-1 reachability (both legs, one core dispatch):** a `.fsm` `machine preset=… gcode="path"
model_error=… map_n=…` statement (`fieldsmith-doc`, `Document.machine_block`) bridges through
`fieldsmith-core::machine_bridge::solve_machine` into `Analysis.machine` (geometry-free sheets take
an early machine-only branch; part+machine sheets attach it after the FEM). The same dispatch serves
the CLI `machine` verb (`fieldsmith machine <sheet.fsm> --gcode <path> --out <compensated.gcode>`),
the `solve`/`api`/`session`/`worker` paths, and the browser via `AnalysisMeta.metaJson`. The MCP
`solve_machine_twin` tool is the document-free analytical leg (mirrors `solve_drone_antenna`):
`{preset|plant, tool, cutting, thermal, gcode|preset_toolpath, model_error_frac, map_n}` →
`{stats, modes, loops, compliance_map/x/y, thermal_peak_um, compensated_gcode}`.

**Workbench (`web/src/app/machine-twin/MachineTwinWorkbench.tsx`):** lazy-mounted modal (LazyMount +
modal-launchers pattern, zero initial-bundle cost). Views:
- Setup: full editable machine spec — envelope X/Y; collapsible X-bridge and Y-beam cards each with
  a `Section` kind selector (solid/hollow/composite-box) + per-kind dimensions + E/ρ/count; Z-ram /
  rail stiffness / blocks-in-path / screw root dia / spindle mass; tool diameter/stickout/E; cutting
  Kc/ap/fz; a thermal-loop enable + simulated thermistor temps (spindle/gantry/bed/reference);
  model-error %; toolpath file import; preset selector. All inputs are `fields.tsx` `NumberInput`
  (commit-on-blur, clamped, expression-capable, `data-testid`-tagged) + `Seg`.
- Post-processing: five canvas heatmaps — compliance Z/X/Y over the envelope (center weakest) +
  deflection field (toolpath XY colored by |deflection|) + residual map (colored by |residual|);
  uncompensated-vs-compensated stats (RMS/max + % reduction) + thermal peak-drift readout; estimated
  modes table; three nested loops status (pre-comp active, thermal active-with-simulated-thermistors
  when enabled, capacitance pending sensors); residual-floor note. A persistent in-modal error
  surface (`role="alert"`, `data-testid="machine-twin-error"`) replaces transient toasts on solve
  failure (gate-2 letter).
- Live re-solve on any param change (analytical, fast). HUD button (🏭), command palette
  `machineTwin.open`, Escape closes.

**Deep-link scheme (mirrors ui://mutiny/*):**
- Web (Chrome wasm): `<app-origin>/?machine-twin=<preset>` — the ui.ts initializer reads the query
  param on load and auto-opens the workbench with the preset. **Concrete link for the exokey clamp:
  `?machine-twin=exokey-clamp`** (e.g. `http://localhost:5173/?machine-twin=exokey-clamp` in dev, or
  the deployed app origin). The preset loads Ian's Duet plant + the exokey §4.2 clamp Op-1 toolpath
  (lazy-loaded ~1 MB G-code, kept out of the cold-load bundle).
- Android app: `fieldsmith://machine-twin/exokey-clamp` (custom scheme) — manifest VIEW/BROWSABLE
  intent-filter + MainActivity.urlForIntent map it to the loopback WebView URL
  `?machine-twin=exokey-clamp` (singleTask already set). A custom scheme routes straight to the app
  with no domain or autoVerify needed. The resource-pattern URI
  `ui://fieldsmith/machine-twin/exokey-clamp` mirrors the same preset path.
- **https app-link: deferred (needs a project-owned domain).** An earlier draft declared
  `https://fieldsmith.app/machine-twin/<preset>`, but `fieldsmith.app` is an unrelated third-party
  site (a retail-PIM SPA), so the link opened in a browser and 404'd; no project web origin is hosted
  yet either. An https app-link only works with a controlled domain hosting the SPA +
  `/.well-known/assetlinks.json` for autoVerify — removed until that exists. The custom scheme above
  is the working deep link meanwhile.

**Success test:** Ian clicks the link → the workbench opens showing the compliance map (center
weakest), the deflection field, the ~94% uncompensated→compensated residual reduction, modes, and
loop status — his physical intuition validates the model visually.

**Verification (the complete feature set, Phases A–D + V82 empirical chatter anchor):** V81
(`docs/verification/V81.md`, 13 checks) exercises the engine (center-weakest Z + position-dependent
X/Y compliance, modes, α·L·ΔT thermal drift, vector compensation error reduction, perfect-model
thermal closure) plus the `.fsm machine` parse/round-trip and the core bridge. V82
(`docs/verification/V82.md`, 12 checks) anchors the 2D swept-disk radial engagement, buried
full-slot + axial-ramp chatter hazard, and climb-vs-conventional spindle-nod diagnostics to the
2026-11-25 6061-T6 fixture-pocket surfacing cut (`?machine-twin=duet-6061-surfacing`,
`fieldsmith://machine-twin/duet-6061-surfacing`, literate sheet
[`examples/machine-twin/duet-6061-surfacing.fsm`](../../examples/machine-twin/duet-6061-surfacing.fsm)
and mirror [`docs/machine-twin/duet-6061-surfacing.md`](../machine-twin/duet-6061-surfacing.md)).
The browser student pass is `web/tests/machinetwin.mjs` (deep link auto-open on both
`exokey-clamp` and `duet-6061-surfacing`, six painted canvases incl. engagement/chatter map,
slot-ramp chatter + zig-zag banding -> unidirectional climb finish toggle, modes/loops, Escape/HUD
round-trip, full-editor control pixel-deltas, thermal activation, 0%-error perfect compensation,
toolpath import, mobile 390 px, no spurious error surface). The MCP co-pilot leg is pinned by
`machine_twin_compensation_over_mcp` in `crates/fieldsmith-mcp/tests/protocol.rs` (preset + inline
toolpath, thermal closure, 6061 surfacing vs finish engagement diagnostics, unknown-preset error).
A literate feature sheet also ships at `examples/machine-twin/exokey-clamp.fsm`
(`@verification_refs: V81`, honest `pending` status — V81 verifies the feature engine, not a
per-sheet `@assert` bless).

**Deferred (hardware / live-process, named not built):** real thermistor/capacitance sensor
integration (Tier 4 — Ian's hardware; the thermal loop is simulated with editable thermistor inputs
+ clear status); machine-validated FRF / chatter stability-lobe diagram (needs a tap-test); the live
flash-tier browser student subagent + MCP co-pilot passes (REVIEW.md tier 1 — a live agent process;
the committed evidence is the scripted e2e + Rust MCP test). Backlash is unmeasured (RRF M425
compensates once measured). The model is reduced-order beam-section + lumped joints (V80 ruled out
machine-scale continuum FEM under the memory cap); compensation is model-accuracy-limited simulation.

## 14. LLT metrology layer (planned — Tier 4 hardware, named not built)

Ian's telecentric laser-line triangulation (LLT) sensor is the general metrology backbone for
multistep machining, not just a tramming probe: part alignment / re-datum, stock verification,
in-process inspection, and the "actual" measure leg of the compensation loop. A line profile per
frame stitches into a dense 2.5D height map when the carriage sweeps; telecentric optics keep lateral
scale constant across the standoff window (no perspective error), so fitted features give trustworthy
centres for alignment.

**Data path (sensor → companion → RRF).** LLT (laser line + telecentric camera) → profile frames
(USB3/GigE) → companion computer (msi-z790 or a Pi, the BYOC worker) → RRF (Duet) over its HTTP API /
the fieldsmith-mcp channel. The companion acquires profiles while RRF sweeps X/Y, stitches the height
map, fits geometry, and writes back `G10 L2` (offset) + `G68` (rotation) or a compensated toolpath.
RRF does not process profiles natively; all fitting lives in the companion — the same architecture as
the MCP co-pilot / BYOC worker. The machine-twin engine (`fieldsmith-solve::machine`,
`solve_machine_twin`) runs alongside as the predictor.

**Calibration (sensor frame → machine frame).** Rigid carriage mount with offset (sx, sy, sz) from the
spindle axis; calibrate against the **M6 fixture grid** (known 25 mm hole pattern) — fit measured hole
centres, solve offset + mm/pixel scale + rotation. Tie height-map Z to machine Z via a `probez.g` touch
at a reference; set Z to the sensor's nominal standoff before scanning (finite measurement window).

**Alignment math (feature fit → G68/G10).** Extract feature edges from the height map; fit a circle
(Kasa / least-squares) to a bore → centre + radius, or lines to edges → corner + angle. With two bore
centres nominal (n1, n2) and measured (m1, m2): dθ = atan2(m2−m1) − atan2(n2−n1); t = m1 − R(dθ)·n1.
Apply `G68 X.. Y.. R<dθ°>` about a reference + `G10 L2 P1 X<t_x> Y<t_y>`. One point gives translation
only; two features give the full rigid transform. For multistep, scan Op-1 features after a
flip / re-fixture and register Op-2 to where they actually are — the G10 clamp's ⌀3.60 sockets / M3
holes are ideal registration features.

**Machine-twin integration.** The height map is "actual" against the engine's predicted
deflection / thermal → residual → refine compensation (the fitted-plant measure loop). The LLT is the
metrology channel that closes loop ③ and seeds the fitted plant; the companion runs predictor + fitter
as one co-pilot.

**Bootstrapping.** The LLT mount parts (Al bracket, standoff Z-stage, tip/tilt adjust, cable strain
relief) are themselves machined on this CNC using the fixture plate + M6 grid — the machine builds its
own sensor, which then measures the parts the machine builds afterwards.

**Hurdles (named).** (1) Reflective surfaced Al — triangulation needs diffuse return; pick blue-laser /
confocal optics or a favourable angle and test on the actual finish (matte G10 reads well, shiny Al may
not). (2) Standoff + finite window vs tall multistep parts. (3) Rigid mount + frame calibration.
(4) VFD EMI on sensor cabling. **Sequencing:** tram now with DTI / BLTouch; bring the LLT online as the
metrology layer next, calibrated against the tapped fixture grid.