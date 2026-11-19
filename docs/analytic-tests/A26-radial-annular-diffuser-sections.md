# A26 — Analytic Benchmark A26: Radial Annular Diffuser SDF Sections (axis=r) & Coupled 1D Radial Darcy Flow (V72)

> **Category**: Analytic Verification Test · **Level**: Analytic Verification · **Verification**: Verified by V72 · Radial axis=r annular sections A(r)=2πr·b, D_h=2b + coupled 1D radial flow
> **Repository Path**: `docs/analytic-tests/A26-radial-annular-diffuser-sections.md` · **Starter Model**: `a26-radial-annular-diffuser.fsm` · **Verification Reports**: `docs/verification/V72.md`

Extract radial flow cross-sections A(r) = 2πr·b(r) and hydraulic diameter D_h(r) = 2b from an axisymmetric annular gap (hub r=5 mm, outer r=20 mm, gap b=4 mm) via `section … axis=r`, march a 1D radial Darcy–Poiseuille pressure residual, and bind the radial pressure profile onto the diffuser wall as lerp(r, …).

## Closed-Form Analytic Reference vs Fieldsmith P2 FEA

| Quantity | Closed-Form Formula | Analytic Reference | Fieldsmith Measured | Difference | Tolerance |
| :--- | :--- | ---: | ---: | ---: | :--- |
| Radial annular flow area A(r) = 2πr·b (b = 4 mm gap) | `A(r) = 2πr·b,  P_w = 2·(2πr) per gap` | **A(6) = 150.796 mm²,  A(19) = 477.522 mm²** | **A(6) = 150.796 mm²,  A(19) = 477.522 mm²** | 0.000% | ≤ 1.0% |
| Radial hydraulic diameter D_h = 4A/P_w = 2b (parallel-plate limit) | `D_h = 4·(2πr·b)/(2·2πr) = 2b` | **8.000 mm** | **8.000 mm** | 0.000% | Exact |
| 1D radial Darcy–Poiseuille pressure residual converges | `d p/d r + 32 μ u_r / D_h² = 0,  u_r = ṁ/(ρ A(r))` | **Δp_radial finite, monotone pressure drop along r** | **Δp_radial ≥ 0** | PASS | Δp ≤ 50 kPa |

## 1. Starter `.fsm` Model

Save or load this script in the Fieldsmith UI (**Tutorials & Benchmarks** drawer) or run via CLI (`fieldsmith solve --report`):

```fsm
name "A26 — Radial Annular Diffuser Sections (axis=r)"
material ti64

let r_hub = 5.0
let r_outer = 20.0
let gap_b = 4.0
let mdot = 0.5

cylinder fluid_annulus r=r_outer h=gap_b at=(0, 0, 2)
cylinder hub r=r_hub h=6 at=(0, 0, 2) subtract

region diffuser_wall = fluid_annulus.side
region hub_base = hub.bottom

support hold_hub hub_base fixed=xyz
load diffuser_press diffuser_wall pressure=0.1 case="RadialFlow"

system radial_1d title="1D Radial Annular Darcy Flow" sector="3D-1D Coupled Fluids" nodes=14 span=(6, 19) axis=r {
  section A_flow prop=area mode=void axis=r h=0.1
  section D_h prop=dh mode=void axis=r h=0.1
  design mdot nominal=0.5 min=0.2 max=1.5 unit="kg/s" symbol="m_dot" category=process
  state p_f init="100" scale=100 unit="kPa" symbol="p_f"
  aux u_r expr="(mdot / 998.0) / (A_flow * 1e-6)"
  aux dp_visc expr="32.0 * 0.001 * u_r / (D_h * D_h)"
  residual p_f eq="d_ds(p_f) + dp_visc" bc_left="p_f - 100.0"
  objective dp_radial expr="100.0 - p_f" reduce=exit kind=upper limit=50.0 unit="kPa" symbol="dp_r"
  bind diffuser_press attr=pressure expr="p_f * 1e-3"
}

solve tref=25

assert "Radial inlet flow area A(6) = 2π·6·4" metric="section.A_flow.entry" target=150.796 tol="1.0%" unit="mm^2"
assert "Radial outlet flow area A(19) = 2π·19·4" metric="section.A_flow.exit" target=477.522 tol="1.0%" unit="mm^2"
assert "Radial hydraulic diameter D_h = 2b = 8" metric="section.D_h.mean" target=8.0 tol="1.0%" unit="mm"
assert "Radial pressure drop within contract" metric="sys.dp_radial" target="<= 50.0" unit="kPa"
```

## 2. Step-by-Step Guided Walkthrough

### 1. Inspect the radial annular diffuser and its axis=r cross-sections *(Lens: `SETUP`)*

The fluid passage is an axisymmetric annular gap (hub r=5 mm subtracted from a r=20 mm, b=4 mm disk). Open the declarative system workbench to see the radial stations march along r ∈ [6, 19] mm; each `section … axis=r` samples the meridional line (r, 0, z) and reports the annular flow area A(r) = 2πr·b and D_h = 2b.

- **Expected Check**: A_flow rises linearly with r (150.8 mm² at r=6 to 477.5 mm² at r=19); D_h stays 8 mm (twice the 4 mm gap).

### 2. Solve the coupled 1D radial flow and bind the radial pressure profile *(Lens: `RESULTS`)*

The 1D radial Darcy–Poiseuille residual marches pressure along r; the bind projects p_f(r) onto the diffuser wall as a continuous lerp(r, …) pressure BC.

- **Expected Check**: Pressure drops monotonically along r (viscous loss), Δp_radial within the 50 kPa contract.

## 3. Theoretical Manual — A26 — Radial Annular Passage Sections & 1D Radial Darcy Flow

For an axisymmetric radial passage between parallel disks separated by gap b, the flow area crossing the cylinder of radius r is A(r) = 2πr·b and the wetted perimeter is P_w = 2·(2πr) (two disk walls), giving the parallel-plate hydraulic diameter D_h = 4A/P_w = 2b. Radial flow marches along r with u_r = ṁ/(ρ A(r)) and a Darcy–Poiseuille viscous gradient.

---
*Generated from `examples/analytic/A26-radial-annular-diffuser-sections.fsm` by `node scripts/gen-sheet-docs.mjs`.*
