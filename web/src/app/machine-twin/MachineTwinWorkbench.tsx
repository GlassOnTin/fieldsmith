// CNC Machine Twin workbench: reusable machine model + deflection pre-compensation, with visual
// setup + post-processing so Ian's physical intuition validates the model. Deep link:
// ?machine-twin=exokey-clamp (mirrors the ui:// resource pattern; see docs/design/cnc-machine-twin.md).
// Engine: fieldsmith_solve::machine via WASM (solveMachineTwin). Abstracts the V80/Q17 proofs.

import { useEffect, useRef, useState } from 'preact/hooks';
import { ui, useApp } from '../ui';
import {
  machineTwinDefaultPlantWasm,
  solveMachineTwinWasm,
  type MachinePlant,
  type MachineTool,
  type MachineCutting,
  type MachineTwinResult,
} from '../../doc/wasm';
import { DEFAULT_TOOL, DEFAULT_CUTTING, PRESETS, loadPresetToolpath } from './presets';

export function openMachineTwinWorkbench(preset = 'exokey-clamp') {
  ui.set('machineTwinPreset', preset);
  ui.set('machineTwinOpen', true);
}
export function closeMachineTwinWorkbench() {
  ui.set('machineTwinOpen', false);
}

// ---- canvas viz helpers ----
function heatColor(t: number): string {
  // blue (low) -> cyan -> green -> yellow -> red (high)
  const t2 = Math.max(0, Math.min(1, t));
  const r = Math.round(255 * Math.max(0, Math.min(1, 1.5 - Math.abs(4 * t2 - 3))));
  const g = Math.round(255 * Math.max(0, Math.min(1, 1.5 - Math.abs(4 * t2 - 2))));
  const b = Math.round(255 * Math.max(0, Math.min(1, 1.5 - Math.abs(4 * t2 - 1))));
  return `rgb(${r},${g},${b})`;
}

function drawComplianceMap(canvas: HTMLCanvasElement, result: MachineTwinResult) {
  const ctx = canvas.getContext('2d');
  if (!ctx) return;
  const { nx, ny, values, min, max } = result.compliance_map;
  const W = canvas.width, H = canvas.height;
  ctx.clearRect(0, 0, W, H);
  const cw = W / nx, ch = H / ny;
  const span = Math.max(1e-9, max - min);
  for (let iy = 0; iy < ny; iy++) {
    for (let ix = 0; ix < nx; ix++) {
      const v = values[iy * nx + ix];
      ctx.fillStyle = heatColor((v - min) / span);
      // canvas y is top-down; envelope y is bottom-up -> flip
      ctx.fillRect(ix * cw, (ny - 1 - iy) * ch, cw + 0.5, ch + 0.5);
    }
  }
}

function drawToolpathField(
  canvas: HTMLCanvasElement,
  result: MachineTwinResult,
  field: 'deflection_um' | 'residual_um',
  envelope: [number, number],
) {
  const ctx = canvas.getContext('2d');
  if (!ctx) return;
  const W = canvas.width, H = canvas.height;
  ctx.clearRect(0, 0, W, H);
  ctx.fillStyle = '#0b0e14';
  ctx.fillRect(0, 0, W, H);
  const pts = result.points.filter((p) => p.cutting);
  if (pts.length === 0) return;
  const vals = pts.map((p) => Math.abs(p[field]));
  const vmax = Math.max(1e-9, ...vals);
  const [ex, ey] = envelope;
  for (const p of pts) {
    const x = (p.x / ex) * W;
    const y = H - (p.y / ey) * H;
    ctx.fillStyle = heatColor(Math.abs(p[field]) / vmax);
    ctx.fillRect(x - 1, y - 1, 2.5, 2.5);
  }
}

function Num({ label, value, onChange, step = 1, unit }: {
  label: string; value: number; onChange: (v: number) => void; step?: number; unit?: string;
}) {
  return (
    <label style={{ display: 'flex', alignItems: 'center', gap: '6px', fontSize: '11px' }}>
      <span style={{ flex: '1', color: 'var(--text-2)' }}>{label}</span>
      <input
        type="number"
        value={value}
        step={step}
        style={{ width: '70px', background: 'var(--panel-2)', color: 'var(--text)', border: '1px solid var(--line)', borderRadius: '4px', padding: '2px 4px', fontSize: '11px' }}
        onChange={(e) => onChange(parseFloat((e.target as HTMLInputElement).value) || 0)}
      />
      {unit && <span style={{ color: 'var(--text-3)', width: '32px' }}>{unit}</span>}
    </label>
  );
}

export function MachineTwinWorkbenchModal() {
  const { ui: u } = useApp();
  const [plant, setPlant] = useState<MachinePlant | null>(null);
  const [tool, setTool] = useState<MachineTool>(DEFAULT_TOOL);
  const [cutting, setCutting] = useState<MachineCutting>(DEFAULT_CUTTING);
  const [modelError, setModelError] = useState(0.15);
  const [gcode, setGcode] = useState<string>('');
  const [gcodeName, setGcodeName] = useState<string>('');
  const [result, setResult] = useState<MachineTwinResult | null>(null);
  const [busy, setBusy] = useState(false);
  const complianceRef = useRef<HTMLCanvasElement | null>(null);
  const deflRef = useRef<HTMLCanvasElement | null>(null);
  const residRef = useRef<HTMLCanvasElement | null>(null);
  const fileRef = useRef<HTMLInputElement | null>(null);

  // Load the preset (machine plant + toolpath) on open / preset change.
  useEffect(() => {
    if (!u.machineTwinOpen) return;
    let cancelled = false;
    (async () => {
      setBusy(true);
      try {
        const p = machineTwinDefaultPlantWasm();
        const tp = await loadPresetToolpath(u.machineTwinPreset);
        if (cancelled) return;
        setPlant(p);
        setGcode(tp);
        setGcodeName(`${u.machineTwinPreset} toolpath`);
      } catch (e) {
        ui.notify(`Machine Twin preset load failed: ${e instanceof Error ? e.message : String(e)}`, 'error', 5000);
      } finally {
        if (!cancelled) setBusy(false);
      }
    })();
    return () => { cancelled = true; };
  }, [u.machineTwinOpen, u.machineTwinPreset]);

  // Live re-solve whenever plant/tool/cutting/gcode/modelError change (analytical, fast).
  useEffect(() => {
    if (!plant || !gcode) return;
    try {
      const r = solveMachineTwinWasm(plant, tool, cutting, gcode, modelError, 41, 41);
      setResult(r);
    } catch (e) {
      ui.notify(`Machine Twin solve failed: ${e instanceof Error ? e.message : String(e)}`, 'error', 5000);
    }
  }, [plant, tool, cutting, gcode, modelError]);

  // Draw the viz when result changes.
  useEffect(() => {
    if (!result) return;
    if (complianceRef.current) drawComplianceMap(complianceRef.current, result);
    if (deflRef.current) drawToolpathField(deflRef.current, result, 'deflection_um', plant?.envelope_mm.slice(0, 2) as [number, number] || [600, 600]);
    if (residRef.current) drawToolpathField(residRef.current, result, 'residual_um', plant?.envelope_mm.slice(0, 2) as [number, number] || [600, 600]);
  }, [result, plant]);

  if (!u.machineTwinOpen) return null;

  const importToolpath = async (file: File) => {
    const text = await file.text();
    setGcode(text);
    setGcodeName(file.name);
  };

  const setPlantField = (fn: (p: MachinePlant) => void) => {
    if (!plant) return;
    const next = structuredClone(plant);
    fn(next);
    setPlant(next);
  };

  const panel: preact.JSX.CSSProperties = {
    background: 'var(--panel-2)', border: '1px solid var(--line)', borderRadius: '8px', padding: '10px',
  };
  const h3: preact.JSX.CSSProperties = { fontSize: '12px', fontWeight: 700, margin: '0 0 8px', color: 'var(--text)' };

  return (
    <div
      class="modal-backdrop"
      data-testid="machine-twin-workbench-modal"
      onClick={(e) => { if (e.target === e.currentTarget) closeMachineTwinWorkbench(); }}
      style={{ position: 'fixed', inset: 0, background: 'rgba(5,8,15,0.78)', backdropFilter: 'blur(4px)', zIndex: 1200, display: 'flex', alignItems: 'center', justifyContent: 'center', padding: '12px' }}
    >
      <div class="modal-card" style={{ width: 'min(1280px, 98vw)', maxHeight: '94vh', background: 'var(--panel)', color: 'var(--text)', border: '1px solid var(--line-strong)', borderRadius: '10px', display: 'flex', flexDirection: 'column', overflow: 'hidden', boxShadow: '0 24px 60px rgba(0,0,0,0.65)' }}>
        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: '10px', padding: '10px 14px', borderBottom: '1px solid var(--line)', background: 'var(--panel-2)', flexWrap: 'wrap' }}>
          <span style={{ fontWeight: 700, fontSize: '14px' }}>🏭 CNC Machine Twin — machine model + deflection compensation</span>
          <div style={{ display: 'flex', gap: '8px', alignItems: 'center' }}>
            <select
              data-testid="machine-twin-preset-select"
              value={u.machineTwinPreset}
              style={{ background: 'var(--panel)', color: 'var(--text)', border: '1px solid var(--line)', borderRadius: '4px', padding: '3px 6px', fontSize: '11px' }}
              onChange={(e) => ui.set('machineTwinPreset', (e.target as HTMLSelectElement).value)}
            >
              {PRESETS.map((p) => <option key={p.id} value={p.id}>{p.label}</option>)}
            </select>
            <button class="btn small" data-testid="machine-twin-import-btn" onClick={() => fileRef.current?.click()}>📂 Import toolpath</button>
            <button class="btn small" onClick={closeMachineTwinWorkbench} data-testid="machine-twin-close">✕ Close</button>
          </div>
        </div>

        <div style={{ display: 'flex', gap: '12px', padding: '12px', overflow: 'auto' }}>
          {/* Setup panel */}
          <div style={{ width: '280px', flexShrink: 0, display: 'flex', flexDirection: 'column', gap: '10px' }}>
            <div style={panel}>
              <div style={h3}>Machine: {plant?.name ?? 'loading…'}</div>
              {plant && (
                <div style={{ display: 'flex', flexDirection: 'column', gap: '5px' }}>
                  <div style={{ fontSize: '10.5px', color: 'var(--text-3)' }}>
                    Envelope {plant.envelope_mm.join('×')} mm · X bridge {plant.gantry.x_bridge.section.kind} · Y beams {plant.gantry.y_beams.section.kind} ×{plant.gantry.y_beams.count}
                  </div>
                  <Num label="Epoxy granite E" value={(plant.gantry.y_beams.section.fill_e ?? 35000) / 1000} step={1} unit="GPa"
                    onChange={(v) => setPlantField((p) => { if (p.gantry.y_beams.section.kind === 'composite_box') p.gantry.y_beams.section.fill_e = v * 1000; })} />
                  <Num label="Rail stiffness" value={plant.rails.stiffness_n_um} step={5} unit="N/µm"
                    onChange={(v) => setPlantField((p) => { p.rails.stiffness_n_um = v; })} />
                  <Num label="Z-ram stiffness" value={plant.gantry.z_ram_stiffness_n_um} step={5} unit="N/µm"
                    onChange={(v) => setPlantField((p) => { p.gantry.z_ram_stiffness_n_um = v; })} />
                  <Num label="Spindle mass" value={plant.spindle.mass_kg} step={0.5} unit="kg"
                    onChange={(v) => setPlantField((p) => { p.spindle.mass_kg = v; })} />
                </div>
              )}
            </div>
            <div style={panel}>
              <div style={h3}>Tool</div>
              <div style={{ display: 'flex', flexDirection: 'column', gap: '5px' }}>
                <Num label="Diameter" value={tool.diameter_mm} step={0.5} unit="mm" onChange={(v) => setTool({ ...tool, diameter_mm: v })} />
                <Num label="Stickout" value={tool.stickout_mm} step={1} unit="mm" onChange={(v) => setTool({ ...tool, stickout_mm: v })} />
                <Num label="Tool E" value={tool.e_mpa / 1000} step={10} unit="GPa" onChange={(v) => setTool({ ...tool, e_mpa: v * 1000 })} />
              </div>
            </div>
            <div style={panel}>
              <div style={h3}>Cutting + model</div>
              <div style={{ display: 'flex', flexDirection: 'column', gap: '5px' }}>
                <Num label="Kc (Al)" value={cutting.kc_mpa} step={50} unit="MPa" onChange={(v) => setCutting({ ...cutting, kc_mpa: v })} />
                <Num label="ap (lateral)" value={cutting.ap_mm} step={0.1} unit="mm" onChange={(v) => setCutting({ ...cutting, ap_mm: v })} />
                <Num label="fz" value={cutting.fz_mm} step={0.01} unit="mm" onChange={(v) => setCutting({ ...cutting, fz_mm: v })} />
                <Num label="Model error" value={modelError * 100} step={1} unit="%" onChange={(v) => setModelError(v / 100)} />
              </div>
            </div>
            <div style={{ ...panel, fontSize: '10.5px', color: 'var(--text-3)' }}>
              Toolpath: {gcodeName || 'none'} {busy && '(loading…)'}
              <input ref={fileRef} type="file" accept=".gcode,.nc,.txt" style={{ display: 'none' }}
                onChange={(e) => { const f = (e.target as HTMLInputElement).files?.[0]; if (f) void importToolpath(f); }} />
            </div>
          </div>

          {/* Post-processing viz */}
          <div style={{ flex: 1, display: 'flex', flexDirection: 'column', gap: '12px', minWidth: 0 }}>
            {result && (
              <div style={{ ...panel, display: 'flex', gap: '16px', flexWrap: 'wrap', alignItems: 'center' }} data-testid="machine-twin-stats">
                <div><b style={{ fontSize: '13px' }}>Uncompensated</b><div style={{ fontSize: '11px', color: 'var(--text-2)' }}>RMS {result.stats.uncomp_rms_um.toFixed(1)} µm · max {result.stats.uncomp_max_um.toFixed(1)} µm</div></div>
                <div><b style={{ fontSize: '13px', color: 'var(--ok)' }}>Compensated</b><div style={{ fontSize: '11px', color: 'var(--text-2)' }}>RMS {result.stats.comp_rms_um.toFixed(1)} µm · max {result.stats.comp_max_um.toFixed(1)} µm</div></div>
                <div><b style={{ fontSize: '13px', color: 'var(--ok)' }}>{result.stats.improvement_pct.toFixed(0)}% reduction</b><div style={{ fontSize: '11px', color: 'var(--text-2)' }}>{result.stats.n_cutting} cutting pts</div></div>
                <div style={{ fontSize: '10.5px', color: 'var(--text-3)' }}>Residual floor: microstep ~{result.residual_floor_um.toFixed(1)} µm + backlash (unmeasured) + model error</div>
              </div>
            )}
            <div style={{ display: 'flex', gap: '12px', flexWrap: 'wrap' }}>
              <div style={panel}>
                <div style={h3}>Tool-point compliance map (µm/N)</div>
                <canvas ref={complianceRef} width={240} height={240} data-testid="machine-twin-compliance-map" style={{ width: '240px', height: '240px', borderRadius: '4px', border: '1px solid var(--line)' }} />
                {result && <div style={{ fontSize: '10px', color: 'var(--text-3)', marginTop: '4px' }}>blue {result.compliance_map.min.toFixed(3)} → red {result.compliance_map.max.toFixed(3)} µm/N (center weakest)</div>}
              </div>
              <div style={panel}>
                <div style={h3}>Deflection field (uncompensated)</div>
                <canvas ref={deflRef} width={240} height={240} data-testid="machine-twin-deflection-field" style={{ width: '240px', height: '240px', borderRadius: '4px', border: '1px solid var(--line)' }} />
                <div style={{ fontSize: '10px', color: 'var(--text-3)', marginTop: '4px' }}>toolpath XY, colored by |deflection|</div>
              </div>
              <div style={panel}>
                <div style={h3}>Residual map (compensated)</div>
                <canvas ref={residRef} width={240} height={240} data-testid="machine-twin-residual-map" style={{ width: '240px', height: '240px', borderRadius: '4px', border: '1px solid var(--line)' }} />
                <div style={{ fontSize: '10px', color: 'var(--text-3)', marginTop: '4px' }}>toolpath XY, colored by |residual|</div>
              </div>
            </div>
            {result && (
              <div style={{ display: 'flex', gap: '12px', flexWrap: 'wrap' }}>
                <div style={{ ...panel, flex: 1, minWidth: '260px' }}>
                  <div style={h3}>Estimated modes (FRF — tap-test pending)</div>
                  <table style={{ fontSize: '11px', width: '100%', borderCollapse: 'collapse' }}>
                    <tbody>
                      {result.modes.map((m) => (
                        <tr key={m.name}><td style={{ padding: '2px 4px', color: 'var(--text-2)' }}>{m.name}</td><td style={{ padding: '2px 4px', textAlign: 'right' }}>{m.freq_hz.toFixed(0)} Hz</td></tr>
                      ))}
                    </tbody>
                  </table>
                </div>
                <div style={{ ...panel, flex: 1, minWidth: '260px' }}>
                  <div style={h3}>Three nested compensation loops</div>
                  <div style={{ fontSize: '11px', display: 'flex', flexDirection: 'column', gap: '4px' }}>
                    <div>① Pre-compensation: <span style={{ color: 'var(--ok)' }}>{result.loops.precomp}</span></div>
                    <div>② Thermal (thermistors): <span style={{ color: 'var(--warn)' }}>{result.loops.thermal}</span></div>
                    <div>③ Capacitance closure: <span style={{ color: 'var(--warn)' }}>{result.loops.capacitance}</span></div>
                  </div>
                  <div style={{ fontSize: '10px', color: 'var(--text-3)', marginTop: '6px' }}>Duet: slow G10 work-offset OK; no kHz override → chatter avoided (SLD), not dynamically corrected.</div>
                </div>
              </div>
            )}
            <div style={{ fontSize: '10px', color: 'var(--text-3)' }}>
              Model-accuracy-limited SIMULATION (no machine cut). Assumptions: Kc, epoxy-granite E, tool E, rail contact — measure (Tier 4) to validate. Deep link: ?machine-twin=exokey-clamp.
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}