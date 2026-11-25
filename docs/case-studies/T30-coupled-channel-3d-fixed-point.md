# T30 — Converged 3D-FEA ↔ 1D Graded-TPMS Channel Fixed-Point Cooling Liner (V83)

> **Category**: Multiphysics Case Study · **Level**: Flagship Multi-Physics · **Verification**: Verified by V83 · Unified SDF/TPMS Channel Extractor + Aitken 3D↔1D Fixed-Point Closure · PASS
> **Repository Path**: `docs/case-studies/T30-coupled-channel-3d-fixed-point.md` · **Starter Model**: `t30-coupled-channel-3d-fixed-point.fsm` · **Verification Reports**: `docs/verification/V83.md`

Unify planar/radial SDF + graded-TPMS `fill_*` section extraction in `analyze_sdf_channel` and close the Aitken-accelerated 3D P2 thermo-elastic ↔ 1D Darcy–Forchheimer channel fixed-point loop (`||ΔT_wall||_∞ ≤ 0.02 °C`, `|Q_1D − Q_3D| / Q_1D < 1%`) with wall-deformation clearance feedback `δ_n(z)`.

## Closed-Form Analytic Reference vs Fieldsmith P2 FEA

| Quantity | Closed-Form Formula | Analytic Reference | Fieldsmith Measured | Difference | Tolerance |
| :--- | :--- | ---: | ---: | ---: | :--- |
| Skin-inset annular Gyroid core area A_core = π((r_out − skin)² − (r_in + skin)²) | `A_core = π(14² − 9²) = 115π` | **361.283 mm²** | **361.203 mm²** | 0.022% | ≤ 1.0% |
| Aitken Δ² 3D-FEA ↔ 1D wall-temperature fixed-point convergence | `max_z \|T_wall^(k+1)(z) − T_wall^(k)(z)\| ≤ 0.02 °C` | **≤ 0.0200 °C in ≤ 8 iters** | **0.0036 °C (5 iters)** | PASS | ≤ 0.02 °C |
| Global 1D enthalpy gain Q_1D vs 3D P2 weak-form Robin heat-flux integral Q_3D | `Q_1D = ṁ c_p (T_out − T_in) = ∫_Γ q_3D dA` | **427.24 W vs 427.24 W** | **0.002%** | 0.002% | ≤ 1.5% |

## 1. Starter `.fsm` Model

Save or load this script in the Fieldsmith UI (**Tutorials & Benchmarks** drawer) or run via CLI (`fieldsmith solve --report`):

```fsm
name "T30 — Converged 3D-FEA ↔ 1D Graded-TPMS Channel Fixed-Point Cooling Liner"
material alsi10mg

let r_in = 8.0
let r_out = 15.0
let c_cell = 4.0
let mdot = 0.035

cylinder jacket r=r_out h=48 at=(0, 0, 24)
cylinder bore r=r_in h=52 at=(0, 0, 24) subtract

region base_flange = jacket.bottom
region hot_liner = bore.side
region outer_case = jacket.side

support fix_flange base_flange fixed=xyz
heatflux hot_gas_flux hot_liner q=1.20 case="ThermalRegen"

fill gyroid sheet cell=c_cell skin=1.0 rho=(0.25, 0.45) curve=1.0 wall=0.30

channel region=hot_liner axis=z mode=porous_fill stations=17 span=(0, 48) mdot=mdot pin=0.80 tin=22.0 twall=140.0 thermal_case="ThermalRegen" pressure_case="JacketPressure" fixed_point=true tol=0.02 max_iters=12 compliance_feedback=true

solve tref=22.0 build=(0, 0)

assert "Aitken 3D-1D fixed-point loop converges within tolerance" metric="channel.converged" target=1 tol="0" unit="flag"
assert "Fixed-point wall-temperature residual below 0.02 °C" metric="channel.wall_residual_c" target="<= 0.02" tol="<= 0.02" unit="°C"
assert "Aitken acceleration converges in at most 8 iterations" metric="channel.iterations" target="<= 8" tol="<= 8" unit="iters"
assert "Skin-inset annular Gyroid core area matches 115π mm²" metric="channel.min_area_mm2" target=361.283 tol="1.5%" unit="mm^2"
assert "1D enthalpy gain closes against 3D surface heat-flux integral (< 1.5%)" metric="channel.energy_balance_pct" target="<= 1.5" tol="<= 1.5" unit="%"
assert "Graded TPMS Darcy-Forchheimer pressure drop stays within 25 kPa" metric="channel.pressure_drop_kpa" target="<= 25.0" tol="<= 25.0" unit="kPa"
assert "Thermo-elastic + pressure wall compliance feedback active (|δ_n| > 0)" metric="channel.max_clearance_change_um" target=">= 0.05" tol=">= 0.05" unit="µm"
```

## 2. Step-by-Step Guided Walkthrough

### 1. Inspect Unified Porous-Fill Cross-Sections & Converged 3D↔1D Closure in Results (3) *(Lens: `RESULTS`)*

Open `?example=coupled-channel-fixed-point` (or select **T30** from **Tutorials & Analytic Tests**). Fieldsmith slices the AlSi10Mg annular jacket (`r_in = 8 mm`, `r_out = 15 mm`, `L = 48 mm`, `fill gyroid sheet cell=4.0 skin=1.0 rho=(0.25, 0.45)`) through the shared `section` / `fill_*` extractor (`A_core = π(14² − 9²) = 361.3 mm²`), iterates the 1D Darcy–Forchheimer + interstitial Nusselt march against 3D P2 steady conduction and thermo-elastic wall deformation `δ_n(z)` using Küttler–Wall vector Aitken Δ² relaxation, and renders the **Coupled 1D↔3D Channel Fixed-Point Closure** card.

- **Expected Check**: The status badge reads `✓ CONVERGED` with `max |ΔT_w| ≤ 0.02 °C`, `Q_1D ↔ Q_3D` closes within `< 1.5%`, and all `7 / 7` live `@assert` contracts pass.

### 2. Launch the Interactive Channel Workbench & Vary Mass Flow `mdot` *(Lens: `RESULTS`)*

Click **Workbench** on the Coupled Channel card (or adjust `let mdot` in Setup / Inspector) to compare `Void Bore` vs `TPMS Fill` (`porous_fill`), toggle `compliance_feedback`, or switch between planar `Z` and axisymmetric radial `R` passages.

- **Expected Check**: Increasing `mdot` raises interstitial Reynolds number `Re_h` and convective conductance `h_conv(z)`, lowering converged 3D `T_wall(z)` and `T_b,out` while increasing Darcy–Forchheimer `Δp`.

## 3. Theoretical Manual — Case Study T30 — Multi-Fidelity Pillar II Closure: Unified SDF/TPMS Sections & Aitken 3D↔1D Fixed-Point Iteration

Unifies 2D planar and radial (`r`) SDF + graded-TPMS porous core extraction across declarative `system { section ... }` blocks and `analyze_sdf_channel`, and closes the two-way fixed-point loop between 1D channel enthalpy/momentum balances and 3D P2 continuum conduction + thermo-elastic deformation.

### T30.1 Unified Skin-Inset TPMS Homogenisation & Küttler–Wall Vector Aitken Δ² Relaxation

```text
−dp/ds = (μ / K(s)) u_D + β(s) ρ_f u_D²,   ṁ c_p dT_b/ds = η_fin(s) h_int(s) a_wet(s) A_core(s) (T_w(s) − T_b(s))
r^(k) = F_3D→1D(x^(k)) − x^(k),   ω_k = −ω_{k−1} (r^(k−1) · Δr^(k)) / ||Δr^(k)||²,   x^(k+1) = x^(k) + ω_k r^(k)
```

Each fixed-point iteration projects `h_region(s)` and `T_b(s)` onto `Γ_region` via continuous `lerp(s, …)` Robin boundary conditions, solves 3D P2 conduction (plus superposed thermal + pressure elasticity when `compliance_feedback=true`) on the single prepared `P2Mesh`, and projects nodal `T_3D` and normal displacement `u · n` back onto station knots using 9-point Duffy hat-basis quadrature dual to `lerp(s, …)`, guaranteeing global discrete energy conservation `Q_1D = Q_3D`.

## 4. Reproducible Automation (MCP / REST API & CLI)

### Evaluate unified porous_fill 1D channel profile over MCP

```json
{
  "tool": "analyze_sdf_channel",
  "arguments": {
    "raw": "{\"axis\":\"z\",\"passage_mode\":\"porous_fill\",\"stations\":17,\"span_mm\":[0,48],\"mass_flow_kg_s\":0.035}\nExtracts skin-inset Gyroid core area A_core(z), permeability K(z), Forchheimer beta(z), and 1D Darcy-Forchheimer pressure drop."
  }
}
```

### Converge 3D-FEA <-> 1D channel fixed-point loop over MCP

```json
{
  "tool": "analyze_sdf_channel",
  "arguments": {
    "raw": "{\"axis\":\"z\",\"passage_mode\":\"porous_fill\",\"stations\":17,\"span_mm\":[0,48],\"mass_flow_kg_s\":0.035,\"inlet_pressure_mpa\":0.8,\"inlet_temp_c\":22.0,\"wall_temp_c\":140.0,\"bind_region\":\"hot_liner\",\"thermal_case\":\"ThermalRegen\",\"pressure_case\":\"JacketPressure\",\"fixed_point\":true,\"tol_c\":0.02,\"compliance_feedback\":true,\"dofs\":12000}\nRuns Aitken-accelerated 3D P2 thermo-elastic <-> 1D porous channel iteration and binds converged lerp(z, ...) BCs."
  }
}
```

### Verify all 7 live engineering contracts

```json
{
  "tool": "verify",
  "arguments": {
    "raw": "{\"dofs\":14000}\nConfirms fixed-point convergence, < 1.5% 1D-3D energy closure, A_core = 115π mm², and thermo-elastic clearance feedback."
  }
}
```

---
*Generated from `examples/case-studies/T30-coupled-channel-3d-fixed-point.fsm` by `node scripts/gen-sheet-docs.mjs`.*
