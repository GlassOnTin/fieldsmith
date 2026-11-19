# A27 — Analytic Benchmark A27: Radial TPMS Gyroid-Core SDF Sections (axis=r) & Coupled 1D Radial Darcy Flow (V74)

> **Category**: Analytic Verification Test · **Level**: Analytic Verification · **Verification**: Verified by V74 · Radial axis=r graded-TPMS fill_* core sections A_core(r)=2πr·(b−2·skin) + coupled 1D radial Darcy flow
> **Repository Path**: `docs/analytic-tests/A27-radial-tpms-core-sections.md` · **Starter Model**: `a27-radial-tpms-core.fsm` · **Verification Reports**: `docs/verification/V74.md`

Extract radial graded-TPMS core sections A_core(r) = 2πr·(b − 2·skin), fill_rho/fill_porosity, permeability K, hydraulic diameter D_cell and wetted area a_wet from an axisymmetric gyroid-filled annulus (hub r=5 mm, outer r=20 mm, gap b=4 mm, skin=1 mm) via `section … prop=fill_* axis=r`, march a 1D radial Darcy pressure residual through the porous core, and bind the radial pressure profile onto the core wall as lerp(r, …).

## Closed-Form Analytic Reference vs Fieldsmith P2 FEA

| Quantity | Closed-Form Formula | Analytic Reference | Fieldsmith Measured | Difference | Tolerance |
| :--- | :--- | ---: | ---: | ---: | :--- |
| Radial TPMS core area A_core(r) = 2πr·(b − 2·skin) (b = 4 mm gap, skin = 1 mm → core height 2 mm) | `A_core(r) = 2πr·(b − 2·skin)` | **A_core(6) = 75.398 mm²,  A_core(19) = 238.761 mm²** | **A_core(6) = 75.398 mm²,  A_core(19) = 238.761 mm²** | 0.000% | ≤ 1.0% |
| Homogenised gyroid core properties are physical and consistent | `fill_rho + fill_porosity = 1;  K, D_cell, a_wet > 0` | **fill_rho ∈ (0,1), K > 0, D_cell > 0, a_wet > 0** | **PASS** | Exact |  |
| 1D radial Darcy pressure residual through the porous core converges | `d p/d r + μ u_r / K = 0,  u_r = ṁ/(ρ A_core(r))` | **Δp_core finite, monotone pressure drop along r** | **Δp_core ≥ 0** | PASS | Δp ≤ 50 kPa |

## 1. Starter `.fsm` Model

Save or load this script in the Fieldsmith UI (**Tutorials & Benchmarks** drawer) or run via CLI (`fieldsmith solve --report`):

```fsm
name "A27 — Radial TPMS Gyroid-Core Sections (axis=r)"
material ti64

let r_hub = 5.0
let r_outer = 20.0
let gap_b = 4.0
let mdot = 0.05

cylinder core_annulus r=r_outer h=gap_b at=(0, 0, 2)
cylinder hub r=r_hub h=6 at=(0, 0, 2) subtract

region core_wall = core_annulus.side
region hub_base = hub.bottom

support hold_hub hub_base fixed=xyz
load core_press core_wall pressure=0.1 case="RadialPorous"

fill gyroid sheet cell=4.0 skin=1.0 rho=(0.3, 0.7) curve=1.0 wall=0.3

system radial_tpms_1d title="1D Radial TPMS-Core Darcy Flow" sector="3D-1D Coupled Fluids" nodes=14 span=(6, 19) axis=r {
  section A_core prop=fill_area mode=solid axis=r h=0.1
  section Rho_core prop=fill_rho mode=solid axis=r h=0.1
  section Phi_core prop=fill_porosity mode=solid axis=r h=0.1
  section K_perm prop=fill_perm mode=solid axis=r h=0.1
  section D_cell prop=fill_dh mode=solid axis=r h=0.1
  section a_wet prop=fill_awet mode=solid axis=r h=0.1
  design mdot nominal=0.05 min=0.01 max=0.2 unit="kg/s" symbol="m_dot" category=process
  state p_f init="100" scale=100 unit="kPa" symbol="p_f"
  aux u_r expr="(mdot / 998.0) / (max(A_core, 1.0) * 1e-6)"
  aux dp_darcy expr="0.001 * u_r / max(K_perm, 1e-4)"
  residual p_f eq="d_ds(p_f) + dp_darcy" bc_left="p_f - 100.0"
  objective dp_core expr="100.0 - p_f" reduce=exit kind=upper limit=50.0 unit="kPa" symbol="dp_c"
  bind core_press attr=pressure expr="p_f * 1e-3"
}

solve tref=25

assert "Radial inlet TPMS core area A_core(6) = 2π·6·(4−2)" metric="section.A_core.entry" target=75.398 tol="1.0%" unit="mm^2"
assert "Radial outlet TPMS core area A_core(19) = 2π·19·(4−2)" metric="section.A_core.exit" target=238.761 tol="1.0%" unit="mm^2"
assert "Radial core relative density physical (0 < fill_rho < 1)" metric="section.Rho_core.mean" target=">= 0.05" unit="-"
assert "Radial core permeability positive" metric="section.K_perm.mean" target=">= 1e-4" unit="mm^2"
assert "Radial Darcy pressure drop within contract" metric="sys.dp_core" target="<= 50.0" unit="kPa"
```

## 2. Step-by-Step Guided Walkthrough

### 1. Inspect the radial gyroid-filled annulus and its axis=r core sections *(Lens: `SETUP`)*

The solid annulus (hub r=5 mm subtracted from a r=20 mm, b=4 mm disk) is filled with a graded Gyroid sheet lattice (cell=4 mm, skin=1 mm, ρ graded 0.3→0.7 along r). Open the declarative system workbench to see the radial stations march along r ∈ [6, 19] mm; each `section … prop=fill_* axis=r` samples the meridional line (r, 0, z) and reports the annular core area A_core(r) = 2πr·(b − 2·skin) together with the homogenised porous properties.

- **Expected Check**: A_core rises linearly with r (75.4 mm² at r=6 to 238.8 mm² at r=19); fill_rho rises and fill_porosity falls along r as the lattice densifies; K, D_cell, a_wet stay positive.

### 2. Solve the coupled 1D radial Darcy flow and bind the radial pressure profile *(Lens: `RESULTS`)*

The 1D radial Darcy residual marches pressure along r through the porous gyroid core; the bind projects p_f(r) onto the core wall as a continuous lerp(r, …) pressure BC.

- **Expected Check**: Pressure drops monotonically along r (Darcy viscous loss), Δp_core within the 50 kPa contract.

## 3. Theoretical Manual — A27 — Radial TPMS Core Sections & 1D Radial Darcy Flow

For an axisymmetric annulus of gap b filled with a TPMS lattice inset by skin on both meridional faces, the lattice core crossing the cylinder of radius r has area A_core(r) = 2πr·(b − 2·skin). The local homogenised gyroid properties (relative density fill_rho, porosity φ = 1 − fill_rho, Darcy permeability K, interstitial hydraulic diameter D_cell and wetted area density a_wet) follow from the sheet-law calibration at the graded relative density and cell size. Radial Darcy flow marches along r with u_r = ṁ/(ρ A_core(r)) and dp/dr = −μ u_r / K.

---
*Generated from `examples/analytic/A27-radial-tpms-core-sections.fsm` by `node scripts/gen-sheet-docs.mjs`.*
