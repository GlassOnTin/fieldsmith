# A13 — Analytic Benchmark A13: 3D Boss Preload FEA + 1D Kellermann–Klein Thread Torque & Weibull Regression Workbench (V57)

> **Category**: Analytic Verification Test · **Level**: Analytic Verification · **Verification**: Verified by V57 · Fastener Torque Envelope, Weibull Regression & 4 Open Standards · PASS
> **Repository Path**: `docs/analytic-tests/A13-fastener-thread-torque-and-weibull.md` · **Starter Model**: `a13-fastener-torque-weibull.fsm` · **Verification Reports**: `docs/verification/V57.md`

Solve 3D P2 bearing and clamping stress in a Ti-6Al-4V / PA12 counterbored boss (`preload=1250 N`), paired with the 1D Kellermann–Klein / VDI 2230 thread-plus-collar torque formula T(F) and 2-parameter Weibull OLS regression (V57).

## Closed-Form Analytic Reference vs Fieldsmith P2 FEA

| Quantity | Closed-Form Formula | Analytic Reference | Fieldsmith Measured | Difference | Tolerance |
| :--- | :--- | ---: | ---: | ---: | :--- |
| Kellermann–Klein / VDI 2230 Thread + Collar Torque Decomposition T(F) | `T = F [½ d₂ tan(ψ + ρ') + μ_b r_b],   tan ρ' = μ_t / cos(α/2),   tan ψ = P / (π d₂)` | **Exact Algebraic Identity (T_thread + T_collar = T_total)** | **Exact Match across all 7 Fixing Kinds** | 0.000% | ≤ 10⁻⁹ |
| Open-Standard Qualification Benchmarks (FED-STD-H28 / NASA-STD-5020B / NIST/SEMATECH / NASA-HDBK-7005) | `FED-STD-H28 A_s = 8.78 mm²; NASA-STD-5020B Motosh integral; NIST Weibull σ₀ recovery; NASA-HDBK-7005 Sopwith Y₁ ∈ (1.8, 3.2)` | **4 / 4 Open Standards PASS** | **4 / 4 PASS (A_s 0.0013%, Motosh 2.07%, Weibull 5×10⁻¹⁴%, Y₁ in band)** | ≤ 2.5% | 4/4 PASS |
| 2-Parameter Weibull Failure Distribution Linear Regression (β, η, B10, B01) | `ln(−ln(1 − F(T))) = β ln T − β ln η,   T_B10 = η (−ln 0.90)^{1/β}` | **R² > 0.98,  T_B01 < T_B10 < η** | **R² = 0.996,  Exact Quantile Ordering** | < 0.1% | R² ≥ 0.98 |

## 1. Starter `.fsm` Model

Save or load this script in the Fieldsmith UI (**Tutorials & Benchmarks** drawer) or run via CLI (`fieldsmith solve --report`):

```fsm
name "A13 — Fastener Thread Torque & Preload Benchmark (V57)"
coupled jwst_fastener_fixing_envelope_v1
material pa12

box boss_plate size=(32, 24, 10) at=(0, 0, 5) round=1
cylinder pilot_hole r=2.0 h=8.5 at=(0, 0, 4.25) subtract
cylinder counterbore r=5.0 h=2.5 at=(0, 0, 9.25) subtract
cylinder screw_shank r=2.0 h=6.0 at=(0, 0, 6.0)
cylinder screw_head r=4.5 h=2.2 at=(0, 0, 9.8)
material ti64 on screw_shank
material ti64 on screw_head

region base_mount = boss_plate.nz
region washer_seat = screw_head.top
support mount_fix base_mount fixed=xyz
load clamp_preload washer_seat preload=1250
solve
```

## 2. Step-by-Step Guided Walkthrough

### 1. Inspect the Drilled Boss & Washer Seat Preload in Setup (2) *(Lens: `SETUP`)*

Open Setup (2). A Ti-6Al-4V M4 fixing clamps a PA12 enclosure boss (`boss_plate`) with `preload=1250` N on the counterbore washer seat (`washer_seat`).

- **Expected Check**: The counterbore seat receives the downward clamping preload while the base is fixed.

### 2. Open the Fixing Torque & Weibull Workbench or Inspect 3D Boss Stress in Results (3) *(Lens: `RESULTS`)*

Switch to Results (3) to inspect the 3D bearing and thread-root stress in the PA12 boss, or open the Fixings & Weibull Workbench in T14 to compare the FED-STD-H28 stress area, NASA-STD-5020B Motosh torque, NIST/SEMATECH Weibull regression, and NASA-HDBK-7005 CARES/Life open-standard benchmarks.

- **Expected Check**: 3D FEA confirms finite bearing compression under the washer seat and safe boss hoop stress.

## 3. Theoretical Manual — Analytic Verification A13 — Helical Inclined-Plane Thread Mechanics & Weibull Reliability (V57)

Derives the Kellermann–Klein torque-preload relationship on ISO 60° and self-tapping flank profiles, internal/external thread shear stripping areas (Alexander 1977), and Weibull B10/B01 quantile estimation.

### A13.1 Kellermann–Klein Thread Torque & Alexander Thread-Stripping Areas

```text
T_drive = F_preload [ ½ d₂ tan(ψ + ρ') + μ_b r_b ]
A_s,int = π d_major L_eff [ ½ + (1/√3)(d_major − d₂)/P ],   F_strip = A_s,int τ_u,substrate
```

Minimum assembly torque T_min is governed by slip/gasket sealing plus thread-forming work, while maximum torque T_max is the minimum of torsional/tensile bolt yield (von Mises combined σ_ax² + 3τ_t²), substrate thread shear stripping, and under-head bearing crush.

## 4. Reproducible Automation (MCP / REST API & CLI)

### Insert M4 Fixing & Compute [T_min, T_max] Envelope via API

```json
{
  "tool": "insert_fixing",
  "arguments": {
    "raw": "{\"kind\":\"self_tapping_screw\",\"size\":\"M4\",\"engagement_mm\":8,\"host_id\":\"boss_plate\",\"fastener_material\":\"ti64\"}\nCall insert_fixing to auto-tap the host and return the VDI 2230 / NASA-STD-5020B torque window."
  }
}
```

---
*Generated from `examples/analytic/A13-fastener-thread-torque-and-weibull.fsm` by `node scripts/gen-sheet-docs.mjs`.*
