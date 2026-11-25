# Duet 2 WiFi 6061-T6 Surfacing & Slot-Ramp Chatter Anchor (2026-11-25 Bench Cut, V82)

> **Category**: Machine Twin Feature Sheet · **Verification**: Verified by [`V82`](../verification/V82.md)
> **Literate `.fsm`**: [`examples/machine-twin/duet-6061-surfacing.fsm`](../../examples/machine-twin/duet-6061-surfacing.fsm)
> **Deep Links**: Web `?machine-twin=duet-6061-surfacing` (compare finish pass via preset `duet-6061-finish`) · Android `fieldsmith://machine-twin/duet-6061-surfacing`

## Physical Bench Observation (2026-11-25)

On 2026-11-25, the home-built Duet 2 WiFi CNC router (`M208 X0:300 Y0:320 Z0:100` active travel over a `600 x 600 x 15 mm` 6061-T6 base plate, HTCNC `4.0KWS1` 4.0 kW water-cooled spindle) surfaced a `300 x 320 mm` fixture pocket with a `⌀ 8.0 x 60 mm` 3-flute DLC carbide flat endmill (`~24 mm` stickout, `0.30 mm` axial DOC, `11,000 RPM`, `1,500 mm/min` = `0.045 mm/tooth`, `5.5 mm` = `68.8%` stepover):

1. **Row 1 full-slot + axial ramp chatter**: Resonant chatter occurred during the initial `20 mm` linear X-ramp (`F500`, `Z +0.20 -> -0.60 mm`) along Row 1 (`Y = 4.0 mm`), where the `⌀ 8.0 mm` endmill cut a `100%` full-width slot (`8.0 mm` WOC, `180 deg` wrap against the `Y = 0` pocket wall) under simultaneous downward axial ramp load.
2. **Row 2..58 open-side stability**: Once Row 2 (`Y = 9.5 mm`) opened one side of the cut (`5.5 mm` / `68.8%` radial engagement, `dz = 0`), the `180 deg` slot confinement broke and the remaining 57 rows ran quieter than the spindle coolant pump, cleaning up the `0.54 mm` P-V bed saddle across all four corners on Pass 2.
3. **Climb (`-X`) vs conventional (`+X`) finish**: Stepping `+Y` (`4 -> 316 mm`), right-to-left (`-X`, climb) passes cut bright and burr-free, while left-to-right (`+X`, conventional) zig-zag passes raised tiny top-edge cusp whiskers and showed spindle-nod shade banding. Running a `0.05 mm` unidirectional `-X` climb finish pass (`duet-6061-finish`, `12,000 RPM`, `5.0 mm` stepover, lifted `G0` return) eliminated both effects.

## Verification & CLI Usage

```bash
fieldsmith solve examples/machine-twin/duet-6061-surfacing.fsm --report --verify
fieldsmith machine examples/machine-twin/duet-6061-surfacing.fsm
```

## Assumptions & Unverified Scope

The engagement analyzer uses a 2D swept-disk stock Z-buffer paired with a zero-order Altintas regenerative chatter prior (`zeta = 0.045` modal damping, `0.035 um/N` ER20 holder/spindle-nose nod compliance, `K_c = 900 MPa` for 6061-T6). Tap-test spindle/bridge FRF measurement, live thermistor telemetry, and capacitance-probe feedback remain Tier 4 hardware tasks.
