# T29 — ExoKey §4.2 Double-Ball Dogbone Clamp — G10/FR4 vs Aluminium 6061/7075 Material & Brinelling Trade Study (V77 / V78)

> **Category**: Multiphysics Case Study · **Level**: Flagship Multi-Physics · **Verification**: Verified by V77 & V78 · 3D Multi-Material Clamp Preload + Hertzian Socket Brinelling Trade
> **Repository Path**: `docs/case-studies/T29-exokey-dogbone-clamp-material-trade.md` · **Starter Model**: `T29-exokey-dogbone-clamp-material-trade.fsm` · **Verification Reports**: `docs/verification/V77.md`, `docs/verification/V78.md`

Evaluate 3D P2 continuum pinch bowing, elastic stress margins, wearable mass, and socket-rim Hertzian line-contact brinelling across G10/FR4, Al 6061-T6, and Al 7075-T6 on the parametric Svalboard ExoKey §4.2 double-ball dogbone clamp.

## Closed-Form Analytic Reference vs Fieldsmith P2 FEA

| Quantity | Closed-Form Formula | Analytic Reference | Fieldsmith Measured | Difference | Tolerance |
| :--- | :--- | ---: | ---: | ---: | :--- |
| Socket-rim Hertz line-contact nominal p0 vs V77 3D P2 G10 socket-rim stress | `p0 = sqrt((F_ball / (2*pi*r_hole)) * E* / (pi*R_ball))` | **145.47 MPa** | **142.3 MPa (V77/V78 h = 0.30 mm)** | 2.44% | <= 25% |
| Al 6061-T6 wedged socket-rim contact pressure vs 276 MPa tensile yield | `p0_wedge = p0 * sqrt(1.6107)` | **316.2 MPa (> 276 MPa yield)** | **Yield SF = 0.87x (BRINELLS)** | Exact | < 1.0x (brinells) |
| Al 7075-T6 wedged socket-rim contact pressure vs 503 MPa tensile yield | `p0_wedge = p0 * sqrt(1.6107)` | **319.6 MPa (< 503 MPa yield)** | **Yield SF = 1.57x (Brinell SF 2.52x)** | Exact | >= 1.0x (elastic) |
| Al 6061-T6 / G10 clamp-plate mass ratio (48 plates/hand wearable penalty) | `rho_6061 / rho_G10 = 2.70 / 1.85` | **1.4595x (+14.4 g/hand)** | **0.950 g vs 0.651 g (V78 mesh vol 351.9 mm^3)** | 0.00% | <= 2.0% |

## 1. Starter `.fsm` Model

Save or load this script in the Fieldsmith UI (**Tutorials & Benchmarks** drawer) or run via CLI (`fieldsmith solve --report`):

```fsm
name "T29 — ExoKey §4.2 Double-Ball Dogbone Clamp Material & Brinelling Trade"
material g10_fr4

let plate_t = 2.0
let dogbone_w = 10.0
let ball_pitch = 14.0
let sock_dia = 3.60
let ball_dia = 4.80
let m3_preload = 184.90
let wedging_k = 1.6107

custommaterial g10_fr4 name="G10/FR4 Laminate (NEMA LI-1 CW min)" e=21000 nu=0.14 yield=345 density=1.85 wall=0.40 yield_z=35.0 shear_z=38.0 source="NEMA LI-1 / MIL-I-24768/27 Grade FR-4"
custommaterial al6061_t6 name="Al 6061-T6 Wrought Plate (95 HB)" e=69000 nu=0.33 yield=276 density=2.70 wall=0.45 source="ASM / MMPDS Al 6061-T6"
custommaterial al7075_t6 name="Al 7075-T6 Aerospace Plate (150 HB)" e=71000 nu=0.33 yield=503 density=2.81 wall=0.45 source="ASM / MMPDS Al 7075-T6"
custommaterial steel_hw name="YA-0562 Ball Stud & M3 Square-Nut Hardware" e=200000 nu=0.30 yield=800 density=7.85 wall=0.80 source="Yeah Racing YA-0562 / DIN 562 M3"

# 24.0 x 10.0 x 2.00 mm R5.0 stadium dogbone clamp plate (Z in [0, plate_t] mm)
box body_bar size=(ball_pitch, dogbone_w, plate_t) at=(0, 0, plate_t / 2)
color "#18A0A8" on body_bar
cylinder end_l r=dogbone_w / 2 h=plate_t at=(-(ball_pitch / 2), 0, plate_t / 2)
color "#18A0A8" on end_l
cylinder end_r r=dogbone_w / 2 h=plate_t at=(ball_pitch / 2, 0, plate_t / 2)
color "#18A0A8" on end_r

# Milled 5.60 x 5.60 x 1.00 mm anti-rotation M3 square-nut pocket + 4x ⌀ 2.00 mm corner dogbone reliefs
box nut_pock size=(5.60, 5.60, 1.20) at=(0, 0, plate_t - 0.40) subtract
cylinder db_pp r=1.00 h=1.20 at=(2.42, 2.42, plate_t - 0.40) subtract
cylinder db_pn r=1.00 h=1.20 at=(2.42, -2.42, plate_t - 0.40) subtract
cylinder db_np r=1.00 h=1.20 at=(-2.42, 2.42, plate_t - 0.40) subtract
cylinder db_nn r=1.00 h=1.20 at=(-2.42, -2.42, plate_t - 0.40) subtract

# Center ⌀ 3.20 mm M3 clearance hole & 2x ⌀ 3.60 mm ball-socket through-holes
cylinder m3_hole r=1.60 h=plate_t + 4.0 at=(0, 0, plate_t / 2) subtract
cylinder sock_l r=sock_dia / 2 h=plate_t + 4.0 at=(-(ball_pitch / 2), 0, plate_t / 2) subtract
cylinder sock_r r=sock_dia / 2 h=plate_t + 4.0 at=(ball_pitch / 2, 0, plate_t / 2) subtract

# Two YA-0562 ⌀ 4.80 mm steel balls seated 0.91 mm into the Z = 0 inner socket rims
sphere ball_l r=ball_dia / 2 at=(-(ball_pitch / 2), 0, -1.49)
material steel_hw on ball_l
color "#6B7280" on ball_l
cylinder post_l r=1.80 h=2.00 at=(-(ball_pitch / 2), 0, -3.20)
material steel_hw on post_l
color "#6B7280" on post_l

sphere ball_r r=ball_dia / 2 at=(ball_pitch / 2, 0, -1.49)
material steel_hw on ball_r
color "#6B7280" on ball_r
cylinder post_r r=1.80 h=2.00 at=(ball_pitch / 2, 0, -3.20)
material steel_hw on post_r
color "#6B7280" on post_r

# Captive DIN 562 steel M3 square nut (5.46 x 5.46 x 1.80 mm) seated on pocket floor
box sq_nut size=(5.46, 5.46, 1.80) at=(0, 0, plate_t - 0.10)
material steel_hw on sq_nut
color "#6B7280" on sq_nut
cylinder nut_bore r=1.50 h=4.00 at=(0, 0, plate_t - 0.10) subtract

region ball_base_l = post_l.bottom
region ball_base_r = post_r.bottom
region nut_face = sq_nut.pz

support fulcrum_l ball_base_l fixed=xyz
support fulcrum_r ball_base_r fixed=yz
load m3_pinch nut_face force=(0, 0, -m3_preload) case="14mm Safe M3 Preload (184.9 N)"
hertz socket_rim indenter=steel_hw r=ball_dia / 2 hole_r=sock_dia / 2 force=m3_preload / 2 wedge=wedging_k

solve build=(0, 0)

assert "Clamp plate elastic safety factor under 184.9 N M3 pinch" metric="part.safety_factor" target=">= 1.8" tol=">= 1.8" unit="x"
assert "Clamp plate out-of-plane pinch bowing bounded" metric="part.max_uz" target="<= 0.025" tol="<= 0.025" unit="mm"
assert "Socket-rim Hertz line-contact p0 validated against V77 FEM (~142 MPa)" metric="hertz_p0:socket_rim" target="142.0" tol="25%" unit="MPa"
assert "Socket-rim wedged Hertz contact stays below yield (anti-brinelling gate)" metric="hertz_yield_sf:socket_rim" target=">= 1.0" tol=">= 1.0" unit="x"
assert "Clamp plate mass within lightweight wearable budget" metric="part.mass_g" target="<= 0.80" tol="<= 0.80" unit="g"
```

## 2. Step-by-Step Guided Walkthrough

### 1. Inspect the Parametric §4.2 Double-Ball Dogbone Assembly & Let Variables *(Lens: `SHAPE`)*

Open **1. Shape** (or open directly via `?example=exokey-clamp`). The clamp plate (`24.0 × 10.0 × 2.00 mm` R5 stadium dogbone, teal `#18A0A8`) seats on two `⌀ 4.80 mm` steel YA-0562 balls (`ball_l`, `ball_r`) through `⌀ 3.60 mm` cylindrical sockets spaced at `ball_pitch = 14.0 mm`, with a milled `5.60 × 5.60 × 1.00 mm` anti-rotation M3 square-nut pocket and four `⌀ 2.00 mm` corner dogbone reliefs. Try editing `ball_pitch` (`14.0` to `18.0 mm`), `plate_t`, `sock_dia`, or `m3_preload` in the Inspector Parameters (`let`) panel.

- **Expected Check**: The stadium bar, socket cutouts, steel balls, support posts, and `hertz socket_rim` bearing check all update associatively from the `let` parameters.

### 2. Review Multi-Material Preload Boundary Conditions in Setup (2) *(Lens: `SETUP`)*

Switch to **2. Setup**. Left ball base (`fulcrum_l`) is pinned (`fixed=xyz`) and right ball base (`fulcrum_r`) is roller-pinned (`fixed=yz`) so longitudinal bending shortening is unconstrained, while `m3_pinch` applies `-184.90 N` (`0.111 N·m` safe M3 torque) across the captive DIN 562 steel square-nut top face (`nut_face`).

- **Expected Check**: Steel hardware volumes (`ball_l`, `post_l`, `ball_r`, `post_r`, `sq_nut`) carry `steel_hw` (`E = 200 GPa`), leaving `doc.material` solely on the clamp plate so material swaps isolate the plate.

### 3. Compare G10/FR4 vs Al 6061-T6 vs Al 7075-T6 Continuum Bowing & Socket Brinelling in Results (3) *(Lens: `RESULTS`)*

Switch to **3. Results**. In the **Multi-Material & Hertzian Bearing Summary** card, click the trade pills `g10_fr4`, `al6061_t6`, and `al7075_t6`. Under `g10_fr4`, all 5 `@assert` contracts pass (`part.max_uz ≈ 0.017 mm`, `hertz_p0 = 145.5 MPa`, wedged `p0 = 184.6 MPa < 345 MPa`, `0.65 g/plate`). Switching to `al6061_t6` cuts plate bowing ~2.3x (`~0.008 mm`) and stays globally elastic (`SF ≈ 1.9x`), yet **fails** the anti-brinelling gate: wedged socket-rim Hertz pressure jumps to `316.2 MPa > 276 MPa` yield (`Yield SF = 0.87x`, `BRINELLS`) plus a `+46%` mass penalty (`+14.4 g/hand` over 48 plates). Switching to `al7075_t6` restores elastic socket margin (`319.6 < 503 MPa`, `Yield SF = 1.57x`) at `+52%` mass, motivating V78's verdict: keep G10/FR4 for production, or pair an Al 7075-T6 body with hardened steel socket inserts.

- **Expected Check**: `g10_fr4` passes 5/5 contracts; `al6061_t6` flips `socket_rim` status to `BRINELLS` (`0.87x < 1.0x`); `al7075_t6` flips `socket_rim` back to `ELASTIC` (`1.57x`) while flagging the wearable mass budget (`~0.99 g > 0.80 g`).

## 3. Theoretical Manual — Multi-Material Clamp Compliance Series Coupling & Socket-Rim Hertzian Brinelling (V77 / V78)

Why continuum bonded-overlap FEA alone can miss localized bearing indentation on machined ball-socket clamps, and how pairing per-material P2 FEA metrics (`part.*`) with closed-form Hertzian line-contact mechanics (`hertz`) resolves the G10 vs Aluminium trade.

### Series Hardware Compliance & Load-Controlled Bending Stress

```text
C_assy = C_plate(E_plate) + C_steel(E_steel),   u_bow(Al) / u_bow(G10) ≈ 1 / 2.27  (vs E_G10 / E_Al ≈ 1 / 3.29)
sigma_plate ≈ M_pinch / Z_net  (load-controlled: ~142–144 MPa across E = 21..71 GPa at h = 0.30 mm)
```

Under a prescribed fastener preload `F = 184.9 N` supported on two steel ball fulcrums at `±7.0 mm`, bending moment in the dogbone span is statically determined by equilibrium rather than stiffness, leaving peak plate von Mises nearly invariant (`~142–144 MPa` at `h = 0.30 mm`) while elastic safety factor tracks material strength (`G10 2.42x`, `6061 1.92x`, `7075 3.49x`). Assembly bowing drops `2.27x` rather than `3.29x` when swapping G10 for Al because the `E = 200 GPa` steel balls, posts, and square nut act as series springs unchanged by the plate swap. Filtering element-centroid `vm_elem` and nodal `|u_z|` to `part.*` prevents `steel_hw` support singularities from masking the clamp plate.

### Socket-Rim Hertzian Line Contact, Conical Wedging & Brinelling Onset

```text
E* = [ (1 - nu_steel^2) / E_steel + (1 - nu_plate^2) / E_plate ]^(-1),   L = 2 * pi * r_hole
p_0 = sqrt( (F_ball / L) * E* / (pi * R_ball) ),   p_0,wedge = p_0 * sqrt(k_wedge),   SF_yield = sigma_y / p_0,wedge
```

Each `⌀ 4.80 mm` steel ball (`R = 2.40 mm`) bears against the `⌀ 3.60 mm` socket rim (`r_hole = 1.80 mm`, circumference `L = 11.31 mm`). At nominal `F_ball = 92.45 N`, Hertz line contact predicts `p_0 = 145.5 MPa` on G10, agreeing within `2.4%` with V77's `142.3 MPa` 3D P2 socket-rim stress. Raising `E_plate` from `21 GPa` (G10) to `69–71 GPa` (Al) nearly triples `E*` (`19.5 -> 57.3–58.5 GPa`), driving nominal `p_0` to `249–252 MPa` and wedged pressure (`k_wedge = 1.6107`) to `316.2 MPa` on Al 6061-T6, which exceeds its `276 MPa` yield (`95 HB`) and causes permanent socket indentation (brinelling) and articulation play. Al 7075-T6 (`503 MPa` yield, `150 HB`) stays elastic (`SF_yield = 1.57x`, subsurface `1.6 * sigma_y` brinell factor `2.52x`), while thermoset G10 (`184.6 MPa` vs `415 MPa` flatwise compressive, electrically insulating in hand sweat) avoids both brinelling and steel-on-aluminium galvanic corrosion.

## 4. Reproducible Automation (MCP / REST API & CLI)

### Verify baseline G10/FR4 clamp contracts (5/5 PASS)

```json
{
  "tool": "verify",
  "arguments": {
    "raw": "{\"dofs\":60000}\nRun 3D P2 FEA + Hertzian socket-rim verification on the baseline G10/FR4 plate."
  }
}
```

### Swap clamp plate material to Al 6061-T6 to expose socket brinelling

```json
{
  "tool": "set_material",
  "arguments": {
    "raw": "{\"material\":\"al6061_t6\"}\nSwitch document primary material to Al 6061-T6 while preserving steel_hw on balls and nut."
  }
}
```

### Re-verify on Al 6061-T6 (observe hertz_yield_sf = 0.87x < 1.0 brinelling failure)

```json
{
  "tool": "verify",
  "arguments": {
    "raw": "{\"dofs\":60000}\nConfirm continuum bowing drops while wedged socket-rim Hertz pressure (316.2 MPa) exceeds 276 MPa yield."
  }
}
```

### Swap clamp plate material to Al 7075-T6

```json
{
  "tool": "set_material",
  "arguments": {
    "raw": "{\"material\":\"al7075_t6\"}\nSwitch document primary material to aerospace Al 7075-T6 (yield 503 MPa)."
  }
}
```

### Restore production G10/FR4 laminate

```json
{
  "tool": "set_material",
  "arguments": {
    "raw": "{\"material\":\"g10_fr4\"}\nRestore the production G10/FR4 laminate configuration."
  }
}
```

---
*Generated from `examples/case-studies/T29-exokey-dogbone-clamp-material-trade.fsm` by `node scripts/gen-sheet-docs.mjs`.*
