# T16 — 4-Inch DeadCat FPV Drone & Gemini Dual-Band (900 MHz + 2.4 GHz) Antenna VNA, 50 Ω Smith Chart & 3D Lobe Optimisation

> **Category**: Multiphysics Case Study · **Level**: Flagship Multi-Physics · **Verification**: Verified by V59 (Dual-Band VNA S₁₁/S₂₁ + 50 Ω Smith Chart + 3D Polar Lobes + CFRP Eddy Loss + Auto-Optimiser)
> **Repository Path**: `docs/case-studies/T16-deadcat-fpv-drone-gemini-antenna.md` · **Starter Model**: `t16-deadcat-4in-gemini-antenna.fsm` · **Verification Reports**: `docs/verification/V59.md`

Design a 4-inch DeadCat carbon-fibre (CFRP) FPV drone airframe with 4 × 1404 brushless motors, 20×20 mm FC/ESC/ELRS stack, Al 7075 camera cage, 4S LiPo, and 3D-printed TPU/PA12 Gemini dual-band antenna pod. Eliminate CFRP eddy-current absorption, dielectric boot detuning, and nose-on shadow nulls via VNA S₁₁/S₂₁ sweeps, 50 Ω Smith Chart matching, and 3D radiation lobe synthesis.

## 1. Starter `.fsm` Model

Save or load this script in the Fieldsmith UI (**Tutorials & Benchmarks** drawer) or run via CLI (`fieldsmith solve --report`):

```fsm
fieldsmith 1
name "4-Inch DeadCat FPV Drone + Gemini Dual-Band (900 MHz / 2.4 GHz) Antenna"
material cf_woven_3k

let wheelbase_mm = 172.0
let cfrp_standoff_mm = 26.00
let antenna_elev_mm = 18.00
let gemini_l900_mm = 135.70
let gemini_l2400_mm = 50.80
let gemini_skew_deg = 88.0
let tpu_pod_wall_mm = 1.50
let match_series_nh = 2.50
let match_shunt_pf = 0.50
let vna_s11_915_db = -15.14
let vna_s11_2440_db = -36.46
let vna_eff_915_pct = 71.6
let vna_eff_2440_pct = 89.8

group cfrp_deadcat_airframe {
  box cfrp_bottom_plate size=(42, 122, 6.8) at=(0, 0, 0)
  box cfrp_top_plate size=(36, 112, 5.5) at=(0, -2, 20.0)
  box arm_front_right size=(97.2, 14.0, 6.8) at=(43.9, 31.4, 0.0) rotate=(0, 0, 16.8)
  box arm_front_left size=(97.2, 14.0, 6.8) at=(-43.9, 31.4, 0.0) rotate=(0, 0, -16.8)
  box arm_rear_right size=(95.9, 13.5, 6.8) at=(38.6, -39.2, 0.0) rotate=(0, 0, -33.1)
  box arm_rear_left size=(95.9, 13.5, 6.8) at=(-38.6, -39.2, 0.0) rotate=(0, 0, 33.1)
  cylinder standoff_fr r=4.2 h=23.0 at=(12, 34, 10)
  cylinder standoff_fl r=4.2 h=23.0 at=(-12, 34, 10)
  cylinder standoff_rr r=4.2 h=23.0 at=(12, -46, 10)
  cylinder standoff_rl r=4.2 h=23.0 at=(-12, -46, 10)
}
color "#1E293B" on cfrp_deadcat_airframe
color "#334155" on cfrp_top_plate
material ti64 on standoff_fr
material ti64 on standoff_fl
material ti64 on standoff_rr
material ti64 on standoff_rl
color "#94A3B8" on standoff_fr
color "#94A3B8" on standoff_fl
color "#94A3B8" on standoff_rr
color "#94A3B8" on standoff_rl

group propulsion_motors_1404 {
  cylinder motor_fr_bell r=9.5 h=13.5 at=(81.8, 42.9, 4.8)
  cylinder motor_fl_bell r=9.5 h=13.5 at=(-81.8, 42.9, 4.8)
  cylinder motor_rr_bell r=9.5 h=13.5 at=(71.3, -60.5, 4.8)
  cylinder motor_rl_bell r=9.5 h=13.5 at=(-71.3, -60.5, 4.8)
  cylinder prop_disc_fr r=50.8 h=1.2 at=(81.8, 42.9, 13.0)
  cylinder prop_disc_fl r=50.8 h=1.2 at=(-81.8, 42.9, 13.0)
  cylinder prop_disc_rr r=50.8 h=1.2 at=(71.3, -60.5, 13.0)
  cylinder prop_disc_rl r=50.8 h=1.2 at=(-71.3, -60.5, 13.0)
}
material ss316l on motor_fr_bell
material ss316l on motor_fl_bell
material ss316l on motor_rr_bell
material ss316l on motor_rl_bell
color "#475569" on motor_fr_bell
color "#475569" on motor_fl_bell
color "#475569" on motor_rr_bell
color "#475569" on motor_rl_bell
color "#38BDF8" on prop_disc_fr
color "#38BDF8" on prop_disc_fl
color "#38BDF8" on prop_disc_rr
color "#38BDF8" on prop_disc_rl

group avionics_and_battery {
  box esc_board_20x20 size=(28, 28, 8.0) round=1.5 at=(0, -4, 4.5)
  box fc_board_20x20 size=(26, 26, 12.0) round=1.5 at=(0, -4, 14.0)
  box elrs_gemini_rx_pcb size=(22, 26, 18.0) round=1.0 at=(0, -34, 10.0)
  box fpv_cam_cage_al7075 size=(22, 19, 22) round=2.0 at=(0, 46, 10.0)
  cylinder fpv_cam_lens r=7.2 h=12.0 at=(0, 53, 10.0) rotate=(90, 0, 0)
  box lipo_4s_850mah size=(30, 58, 22) round=3.0 at=(0, -4, 30.0)
}
color "#059669" on esc_board_20x20
color "#10B981" on fc_board_20x20
color "#2563EB" on elrs_gemini_rx_pcb
material alsi10mg on fpv_cam_cage_al7075
color "#94A3B8" on fpv_cam_cage_al7075
color "#0284C7" on fpv_cam_lens
material petg on lipo_4s_850mah
color "#F59E0B" on lipo_4s_850mah

group gemini_dual_band_antenna_assy {
  box tpu_standoff_boom size=(18, 50.0, 9.5) round=2.5 at=(0, -61.0, 14.0) rotate=(-14, 0, 0)
  box tpu_dipole_crossbar size=(26, 10.0, 10.0) round=3.0 at=(0, -84.0, 26.0)
  cylinder coax_feed_port1 r=2.0 h=50.0 at=(4.5, -61.0, 14.0) rotate=(76, 0, 0)
  cylinder coax_feed_port2 r=2.0 h=50.0 at=(-4.5, -61.0, 14.0) rotate=(76, 0, 0)
  cylinder gemini_p1_900mhz_dipole r=1.8 h=135.7 round=0.6 at=(6.0, -84.0, 26.0) rotate=(-14, 44.0, 0)
  cylinder gemini_p1_2400mhz_sleeve r=2.8 h=50.8 round=0.8 at=(6.0, -84.0, 26.0) rotate=(-14, 44.0, 0)
  cylinder gemini_p2_900mhz_dipole r=1.8 h=135.7 round=0.6 at=(-6.0, -84.0, 26.0) rotate=(-14, -44.0, 0)
  cylinder gemini_p2_2400mhz_sleeve r=2.8 h=50.8 round=0.8 at=(-6.0, -84.0, 26.0) rotate=(-14, -44.0, 0)
  cylinder tpu_boot_cap_p1 r=3.5 h=67.8 round=1.2 at=(6.0, -84.0, 26.0) rotate=(-14, 44.0, 0)
  cylinder tpu_boot_cap_p2 r=3.5 h=67.8 round=1.2 at=(-6.0, -84.0, 26.0) rotate=(-14, -44.0, 0)
}
material pa12 on tpu_standoff_boom
material pa12 on tpu_dipole_crossbar
material pa12 on tpu_boot_cap_p1
material pa12 on tpu_boot_cap_p2
material cucrzr on coax_feed_port1
material cucrzr on coax_feed_port2
material cucrzr on gemini_p1_900mhz_dipole
material cucrzr on gemini_p1_2400mhz_sleeve
material cucrzr on gemini_p2_900mhz_dipole
material cucrzr on gemini_p2_2400mhz_sleeve
color "#0EA5E9" on tpu_standoff_boom
color "#0284C7" on tpu_dipole_crossbar
color "#D97706" on coax_feed_port1
color "#D97706" on coax_feed_port2
color "#F59E0B" on gemini_p1_900mhz_dipole
color "#FDE047" on gemini_p1_2400mhz_sleeve
color "#F59E0B" on gemini_p2_900mhz_dipole
color "#34D399" on gemini_p2_2400mhz_sleeve
color "#38BDF8" on tpu_boot_cap_p1
color "#38BDF8" on tpu_boot_cap_p2

group rf_3d_radiation_lobe_envelope {
  torus lobe_rear_main_toroid major=37.0 minor=10.7 at=(0, -95.3, 26.0) rotate=(12, 0, 0)
  torus lobe_forward_diffraction_sector major=17.8 minor=5.5 at=(0, -73.3, 30.0) rotate=(-8, 0, 0)
}
color "#10B981" on rf_3d_radiation_lobe_envelope
color "#10B981" on lobe_rear_main_toroid
color "#10B981" on lobe_forward_diffraction_sector

region rear_standoff_mount = cfrp_bottom_plate.nz
region top_deck = motor_fr_bell.top + motor_fl_bell.top + motor_rr_bell.top + motor_rl_bell.top + arm_front_right.pz + arm_front_left.pz + arm_rear_right.pz + arm_rear_left.pz + cfrp_top_plate.pz
support bench_fix rear_standoff_mount fixed=xyz
load prop_thrust top_deck force=(0, 0, 64)
```

## 2. Step-by-Step Guided Walkthrough

### 1. Inspect the Unoptimised Tucked CFRP Build (d_cfrp = 6.5 mm, Detuned TPU Boot, 38° Skew) *(Lens: `SHAPE`)*

In the embedded Gemini Dual-Band Antenna VNA & Smith Chart Workbench card above (or by clicking "📡 Open Full Smith / VNA / Lobe Workbench…"), click "⚠️ Load Unoptimised Tucked Build (6.5 mm Standoff)". When the coaxial dipole is tucked only 6.5 mm behind the conductive 3K woven carbon-fibre plate inside a thick 3.2 mm TPU boot (ε_r = 2.95) at a narrow 38° V-angle, image currents in the carbon plate cancel radiation resistance R_rad while inducing heavy Leontovich eddy-current ohmic loss R_cfrp. Both 915 MHz (S₁₁ = −0.5 dB, VSWR 35.4, η = 6.5%) and 2.44 GHz (S₁₁ = −1.2 dB, VSWR 14.0, η = 16.7%) sit near the outer rim of the 50 Ω Smith Chart.

- **Expected Check**: Loading the unoptimised tucked build turns the qualification badge red ("DETUNED / CFRP EDDY LOSS"), shows S₁₁ > −1.5 dB on both bands, and colors the 3D radiation lobe toroid crimson (#F43F5E) in the CAD viewport.

### 2. Read the 50 Ω Smith Chart Γ(f) Trajectory & Dual-Band VNA Scattering (S₁₁, S₂₁) *(Lens: `SHAPE`)*

Open the full Antenna VNA / Smith / 3D Lobe Workbench ("📡 Antenna…" in the Shapes header or the button above). Inspect Panel 1 (50 Ω Smith Chart): the green dashed circle marks the VSWR = 2:1 qualification boundary (|Γ| = 0.333, S₁₁ = −9.54 dB). In the tucked build, the amber 820–980 MHz curve and cyan 2.30–2.58 GHz curve sit far in the upper-right inductive/high-VSWR region because the thick TPU boot shifts resonance downward by −95 MHz and −140 MHz while narrow 38° port skew causes severe mutual coupling (S₂₁ = −5.7 dB, ECC = 0.950).

- **Expected Check**: The Smith Chart clearly displays the complex impedance Z_in = R + jX Ω and reflection coefficient |Γ| at 915 MHz and 2.44 GHz relative to the 50 Ω bullseye.

### 3. Analyse Far-Field 3D Radiation Lobes G(θ, φ) & Carbon/Battery Shadow Nulls *(Lens: `SHAPE`)*

In Panel 3 (Far-Field Radiation Lobe G(θ, φ)), switch between the "Yaw Horizon (XY)", "Pitch Elevation (YZ)", and "Roll Bank (XZ)" cuts and toggle between 915 MHz and 2.44 GHz. Notice the forward NOSE +Y (90°) diffraction shadow cast by the conductive CFRP plates, 4 × 1404 motor bells, Al 7075 camera cage, and top-mounted 4S LiPo pack. With a narrow 38° skew and 4 mm elevation, the p10 blind-spot floor drops to −11.7 dBi.

- **Expected Check**: The polar diagram plots Port 1 (amber), Port 2 (purple), and the Gemini Diversity Combined envelope (emerald) alongside the red p10 blind-spot floor circle.

### 4. Run Automated Multi-Objective Geometry & Conjugate L-Network Optimisation *(Lens: `SHAPE`)*

Click "⚡ Auto-Optimise Geometry & L/C Match". The coordinate/Nelder–Mead + analytical L-network optimiser extends the rear TPU standoff boom clear of the CFRP eddy-current near-field (d_cfrp ≥ 24 mm, elevation z_pod ≥ 16 mm), spreads the Gemini V-arms to orthogonal polarisation diversity (86°–92° skew, dropping S₂₁ below −17 dB and ECC to 0.001), trims L_900 and L_2400 by 1/√ε_eff to pre-compensate for TPU dielectric wave slowing, and synthesises the feed L-network (L_ser, C_sh) to bullseye both 915 MHz and 2.44 GHz inside the 50 Ω Smith Chart center (S₁₁ < −38 dB, VSWR ≤ 1.02, η = 80%–92%).

- **Expected Check**: The qualification badge turns emerald ("PASS · DUAL-BAND 50 Ω MATCHED & CFRP DECOUPLED"), the 3D radiation lobe envelope in the CAD viewport turns emerald (#10B981), and p10 blind-spot gain improves by > +10 dB.

### 5. Solve 3D Structural Stress & Inspect Active RF Equations in Theory (6) *(Lens: `RESULTS`)*

Click "Go to Results →" (or press 3) to solve the 3D quadratic (P2) tetrahedral structural stress on the 3K woven CFRP DeadCat frame under the 18 N prop-thrust load, then open Theory (6) to verify that Equation #11 ("Dual-Band RF VNA Scattering (S₁₁, S₂₁), 50 Ω Smith Chart & Anisotropic CFRP Eddy-Current Coupling") is active alongside the orthotropic composite Tsai–Wu continuum equations.

- **Expected Check**: Results (3) solves the DeadCat airframe structural deflection and stress, and Theory (6) displays the active RF VNA / Smith Chart / CFRP Leontovich equations with live let parameters.

## 3. Theoretical Manual — Chapter 16: Coupled RF Electromagnetics on Composite Drone Airframes — VNA Scattering (S₁₁, S₂₁), 50 Ω Smith Chart Trajectories, Anisotropic CFRP Eddy-Current Loss & 3D Diversity Lobes

Derives the coupled electromagnetic formulation for dual-band (868/915 MHz + 2.4 GHz ExpressLRS Gemini Xrossband) diversity antennas integrated onto conductive 3K woven carbon-fibre (CFRP) multirotor airframes with 3D-printed TPU/PA12 dielectric mounts, brushless motor bells, and LiPo battery shadowing.

### 16.1 Anisotropic CFRP Leontovich Surface Impedance & Near-Field Eddy-Current Absorption

```text
δ_skin(f) = 1 / √(π f μ₀ σ_cfrp),     Z_s(f) = (1 + j) / (σ_cfrp δ_skin(f))
R_rad(d_cfrp) = R_rad,0 · (1 − 0.78 exp(−3.8 d_cfrp / λ)),     R_cfrp(d_cfrp) = R_s0 (f / 1 GHz)^0.65 exp(−4.6 d_cfrp / λ)
η_rad(f) = R_rad / (R_rad + R_cfrp + R_diel + R_ohmic),     η_tot(f) = (1 − |Γ(f)|²) · η_rad(f)
```

Unlike fiberglass or polymer frames, 3K woven carbon-fibre composite (CFRP) has high in-plane electrical conductivity (σ_cfrp ≈ 1.5 × 10⁴ S/m) but finite skin depth δ_skin. When a dipole element is mounted at a small standoff distance d_cfrp ≪ λ/4 parallel to a carbon plate or swept arm, anti-phase image currents induced in the conductive carbon sheet cancel far-field radiation resistance R_rad while dissipating transmitter power as eddy-current Joule heat R_cfrp = ∮ |H_tan|² Re(Z_s) dS in the carbon laminate.

### 16.2 TPU / PA12 Dielectric Pod Loading & Effective Permittivity Wave Slowing

```text
ε_eff(t_pod, ε_r) = 1 + q_fill(t_pod) · (ε_r − 1),     v_p = c₀ / √ε_eff
f_res = c₀ / (2 (L_tip + 0.9 d_wire) √ε_eff) − Δf_cfrp(d_cfrp)
L_opt(f_target) = (c₀ / (2 f_target √ε_eff)) − 0.9 d_wire
```

Encapsulating the dipole arms inside a 3D-printed TPU 95A (ε_r ≈ 2.75–2.95, tan δ ≈ 0.014–0.022) or SLS PA12 Nylon (ε_r ≈ 2.65) protective boot increases the local filling factor q_fill around the high-E-field dipole tips. This slows the guided phase velocity by 1/√ε_eff and shifts the unloaded half-wave resonance downward by 60–150 MHz unless the physical element lengths L_900 and L_2400 are pre-shortened to compensate.

### 16.3 2-Port VNA Scattering Matrix (S₁₁, S₂₁, VSWR), 50 Ω Smith Chart & L-Network Matching

```text
z_norm(f) = Z_in(f) / Z₀ = r + j x,     Γ(f) = (Z_in(f) − Z₀) / (Z_in(f) + Z₀) = (z_norm − 1) / (z_norm + 1)
S₁₁(dB) = 20 log₁₀|Γ(f)|,     VSWR = (1 + |Γ(f)|) / (1 − |Γ(f)|)
S₂₁(dB) = 20 log₁₀|Z₁₂(d_port, α_skew) / (2 Z₀)|,     ECC = |S₁₁* S₁₂ + S₂₁* S₂₂|² / ((1 − |S₁₁|² − |S₂₁|²)(1 − |S₂₂|² − |S₁₂|²))
```

The bilinear Möbius transformation Γ = (z − 1)/(z + 1) maps the right half of the complex impedance plane Re(Z_in) ≥ 0 onto the unit disk |Γ| ≤ 1 of the 50 Ω Smith Chart. For an ExpressLRS Gemini dual-transceiver link, both Port 1 and Port 2 must simultaneously satisfy S₁₁ ≤ −10 dB (VSWR ≤ 1.92, inside the green |Γ| = 1/3 circle) across both 868/915 MHz and 2.40–2.48 GHz while maintaining port-to-port isolation S₂₁ ≤ −15 dB and Envelope Correlation Coefficient ECC < 0.05 via orthogonal V-dipole skew α_skew ≈ 86°–90°.

### 16.4 3D Far-Field Radiation Pattern G(θ, φ), Airframe Shadow Diffraction & Link Budget

```text
G_p(θ, φ) = η_tot · D_dipole(θ, φ; α_p) · A_cfrp(θ, φ; d_cfrp, z_pod) · A_motors(θ, φ) · A_lipo(θ, φ)
G_Gemini(θ, φ) = 10 log₁₀( max(g₁, g₂) + 0.35 min(g₁, g₂) )
R_LOS(km) = (λ / 4π) · 10^((P_tx + G_p10 + G_rx − S_rx − M_fade) / 20)
```

In flight, a 4-inch DeadCat quadcopter pitches and banks through all attitudes (θ, φ). While a single dipole has deep axial nulls (−18 dBi) along its wire axis and a forward shadow cast by the conductive carbon frame and LiPo battery, an elevated orthogonal V-tail Gemini pod (α_skew ≈ 88°, z_pod ≥ 16 mm) fills each port’s axial null with the orthogonal port’s peak lobe, raising the 10th-percentile (p10) spherical blind-spot floor above 0 dBi.

## 4. Reproducible Automation (MCP / REST API & CLI)

### Step 1: Evaluate VNA Sweep, 50 Ω Smith Chart & 3D Lobes on Unoptimised Tucked Build (`solve_drone_antenna`) (`solve_drone_antenna`)

Runs the coupled electromagnetic VNA & 3D radiation lobe solver on the unoptimised tucked preset (`cfrp_standoff_mm = 6.5`, detuned `3.2 mm` TPU boot, `38°` skew) and syncs the 3D DeadCat assembly into the workspace.

```json
{
  "tool": "solve_drone_antenna",
  "arguments": {
    "preset": "unoptimised_tucked",
    "sync_to_document": true
  }
}
```

### Step 2: Run Automated Multi-Objective Geometry & L/C Matching Optimiser (`optimise_drone_antenna`) (`optimise_drone_antenna`)

Optimises CFRP standoff `d_cfrp`, elevation `z_pod`, dielectric-compensated dipole lengths `L_900` & `L_2400`, orthogonal diversity skew `α_skew`, and conjugate L-network matching (`L_ser`, `C_sh`), then updates the 3D `.fsm` DeadCat drone in the viewport.

```json
{
  "tool": "optimise_drone_antenna",
  "arguments": {
    "preset": "unoptimised_tucked",
    "max_iters": 8,
    "sync_to_document": true
  }
}
```

### Step 3: Solve 3D P2 Structural Stress on the 4-Inch DeadCat CFRP Frame (`solve_study`) (`solve_study`)

Runs the 3D quadratic (P2) tetrahedral finite-element solver on the optimised 4-inch DeadCat carbon-fibre airframe under the 18 N prop-thrust load.

```json
{
  "tool": "solve_study",
  "arguments": {
    "include_fine": false
  }
}
```

## 5. VNA Measurement Rig Plan (anchoring the model to measured traces)

The workbench import path (`.s1p`/`.s2p` Touchstone) and the import → anchor → compare flow are
shipped and proven on a labelled synthetic reference trace (V76). The over-the-air measurement itself
needs VNA hardware. This section specifies the rig that captures the real traces for the lr2021
dual-band antenna: the sub-GHz channel at **868.9 MHz** and the 2.4 GHz ELRS Xrossband edges at
**2404.5 MHz** and **2482.5 MHz**. It is buildable from hobbyist gear.

### 5.1 Instrument

A 2-port vector network analyzer covering both bands (roughly 800 MHz to 2.6 GHz):

- **LiteVNA 64** (50 kHz–6.3 GHz, 2-port) or **NanoVNA V2 Plus4 / Plus4 Pro** (50 kHz–4.4 GHz, 2-port).
  Both cover 868.9 MHz and 2.4 GHz and export Touchstone. These are the recommended hobbyist choices.
- The original **NanoVNA-H4** (10 kHz–1.5 GHz) covers only the sub-GHz band (868.9 MHz); it cannot
  measure 2.4 GHz. Use it only if the 2.4 GHz band is out of scope.
- Scalar alternative (return loss only, no phase/Smith chart): a spectrum analyzer with a tracking
  source plus a directional bridge covering both bands (typically used pro gear). This gives |S11|
  but not complex Γ, so the Smith-chart and impedance anchoring lose information; a VNA is preferred.

A 2-port VNA is needed for the full picture: port 1 measures the antenna match (S11), and the second
port measures Port 1 ↔ Port 2 diversity isolation (S21). A 1-port capture (S11 only) is enough for the
match anchor and is the minimum viable measurement.

### 5.2 Calibration

- **SOLT** (short–open–load–thru) at the coax reference plane, i.e. at the VNA port connectors or the
  far end of the phase-stable coax pigtail. For a 1-port match capture, SOL on port 1 is sufficient;
  for 2-port isolation, run the full SOLT including the thru step.
- Use the cal kit that matches the VNA connectors (SMA standards; most NanoVNA/LiteVNA kits ship with
  one). Calibrate at the sweep range and point count you will measure with.
- **Move the reference plane to the antenna feed** with port extension (electrical-delay subtraction
  of the pigtail/fixture) or fixture de-embedding. Port extension removes the pigtail phase length;
  for higher accuracy, characterise the fixture as a 2-port `.s2p` and de-embed it. Without this step
  the measured resonance includes the feed line, not just the antenna.

### 5.3 Antenna fixture and reference plane

- Feed the Gemini dipole pair through a **u.FL-to-SMA pigtail** or an **SMA edge-launch** connector,
  matching the antenna under test. The reference plane is the antenna feed point after de-embedding
  the pigtail (§5.2).
- Mount the antenna on a **CFRP mock ground plane** (a carbon plate at the design standoff `d_cfrp`
  and elevation `z_pod`) to replicate the drone's near-field eddy-current loading. Capture once in
  free space and once on the CFRP mock to separate the antenna's own match from the carbon-frame
  loading the model predicts.
- Measure in free space: hold the antenna on a non-conductive foam/plastic stand, clear of hands,
  bench, and metal by at least several wavelengths (λ ≈ 345 mm at 868.9 MHz, so ≥ 1 m clearance).
- For 2-port isolation, terminate the unused diversity port in a **50 Ω load** when measuring S11,
  then measure S21 between the two ports.

### 5.4 Trace format and sweep

- **Touchstone `.s1p`** (1-port S11) for the match anchor; **`.s2p`** (2-port S11/S21/S12/S22) for
  diversity isolation. The workbench parses both (`parse_touchstone_vna`).
- Option line `# GHz S DB R 50` (MHz also accepted; DB, MA, and RI formats all parse). Reference
  impedance 50 Ω.
- Sweep **800–1000 MHz** (covers 868.9 MHz) and **2300–2600 MHz** (covers 2404.5 / 2482.5 MHz), or a
  single wide **100–3000 MHz** sweep. Use **≥ 401 points per band** so the resonance is resolved
  (the NanoVNA default of 101 points is too coarse for the anchor's resonance fit).
- Export from the VNA capture software (NanoVNA Saver, LiteVNA software) as `.s1p`/`.s2p`.

### 5.5 Hardware Ian must provide

1. A 2-port VNA covering both bands: **LiteVNA 64** or **NanoVNA V2 Plus4** (§5.1).
2. A **SOLT cal kit** matching the VNA connectors (SMA short/open/load/thru).
3. **u.FL-to-SMA / SMA pigtails and adapters**, plus phase-stable coax.
4. The **antenna under test** (Gemini dual-band dipole pair) and a **CFRP mock ground-plane plate**.
5. **50 Ω terminations** for the unused diversity port.
6. A **non-conductive stand** (foam/plastic) for free-space measurement.
7. A **laptop** with VNA capture software to export the `.s1p`/`.s2p`.

### 5.6 Flow once the hardware arrives

Capture the `.s1p`/`.s2p` per §5.4, then in the Antenna VNA Workbench: **Overlay Bench VNA** (import)
→ **Anchor Model to Bench Trace** (trim the dipole arms onto the measured resonances, re-synthesise the
L-network) → read the **compare readout** (simulated vs measured return loss, VSWR, and impedance at
each band target, plus RMS S11/Γ error across 868.9 MHz and 2404.5/2482.5 MHz). V76 demonstrates this
exact flow today on a clearly-labelled synthetic reference; the real trace replaces the synthetic one
when the rig is built. The anchor is a resonance-aligning fit, not a full multi-objective S-parameter
optimiser; the existing Auto-Optimiser remains the tool for full geometry/match synthesis.
