// CNC Machine Twin workbench: reusable machine model + deflection pre-compensation, with a full
// visual setup + post-processing interface so Ian's physical intuition validates the model. Deep
// link: ?machine-twin=exokey-clamp (mirrors the ui:// resource pattern; docs/design/cnc-machine-twin.md).
// Engine: fieldsmith_solve::machine via WASM (solveMachineTwin). Abstracts the V80/Q17 proofs.

import { useEffect, useRef, useState } from 'preact/hooks';
import { ui, useApp } from '../ui';
import { NumberInput, Seg } from '../fields';
import {
  machineTwinDefaultPlantWasm,
  solveMachineTwinWasm,
  type MachinePlant,
  type MachineBeam,
  type MachineSection,
  type MachineTool,
  type MachineCutting,
  type MachineThermalState,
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
  const t2 = Math.max(0, Math.min(1, t));
  const r = Math.round(255 * Math.max(0, Math.min(1, 1.5 - Math.abs(4 * t2 - 3))));
  const g = Math.round(255 * Math.max(0, Math.min(1, 1.5 - Math.abs(4 * t2 - 2))));
  const b = Math.round(255 * Math.max(0, Math.min(1, 1.5 - Math.abs(4 * t2 - 1))));
  return `rgb(${r},${g},${b})`;
}
function drawComplianceMap(canvas: HTMLCanvasElement, map: { nx: number; ny: number; values: number[]; min: number; max: number }) {
  const ctx = canvas.getContext('2d');
  if (!ctx) return;
  const { nx, ny, values, min, max } = map;
  const W = canvas.width, H = canvas.height;
  ctx.clearRect(0, 0, W, H);
  const cw = W / nx, ch = H / ny;
  const span = Math.max(1e-9, max - min);
  for (let iy = 0; iy < ny; iy++) {
    for (let ix = 0; ix < nx; ix++) {
      ctx.fillStyle = heatColor((values[iy * nx + ix] - min) / span);
      ctx.fillRect(ix * cw, (ny - 1 - iy) * ch, cw + 0.5, ch + 0.5);
    }
  }
}
function drawToolpathField(canvas: HTMLCanvasElement, result: MachineTwinResult, field: 'deflection_um' | 'residual_um', envelope: [number, number]) {
  const ctx = canvas.getContext('2d');
  if (!ctx) return;
  const W = canvas.width, H = canvas.height;
  ctx.fillStyle = '#0b0e14';
  ctx.fillRect(0, 0, W, H);
  const pts = result.points.filter((p) => p.cutting);
  if (pts.length === 0) return;
  const vmax = Math.max(1e-9, ...pts.map((p) => Math.abs(p[field])));
  const [ex, ey] = envelope;
  for (const p of pts) {
    ctx.fillStyle = heatColor(Math.abs(p[field]) / vmax);
    ctx.fillRect((p.x / ex) * W - 1, H - (p.y / ey) * H - 1, 2.5, 2.5);
  }
}

// ---- editor primitives ----
function Field(p: { label: string; value: number; onChange: (v: number) => void; min?: number; max?: number; step?: number; unit?: string; testId?: string; integer?: boolean }) {
  return (
    <label style={{ display: 'flex', alignItems: 'center', gap: '6px', fontSize: '11px', justifyContent: 'space-between' }}>
      <span style={{ color: 'var(--text-2)' }}>{p.label}{p.unit ? ` (${p.unit})` : ''}</span>
      <NumberInput value={p.value} onChange={(v) => p.onChange(v)} min={p.min} max={p.max} step={p.step} integer={p.integer} label={p.label} testId={p.testId} />
    </label>
  );
}

function defaultSection(kind: MachineSection['kind']): MachineSection {
  if (kind === 'solid_box') return { kind, w: 40, h: 80 };
  if (kind === 'hollow_box') return { kind, outer: [40, 80], inner: [30, 70] };
  return { kind: 'composite_box', outer: [100, 140], wall: 3, wall_e: 200000, fill_e: 35000, fill_rho: 2.3 };
}

function SectionFields({ section, onChange, prefix }: { section: MachineSection; onChange: (s: MachineSection) => void; prefix: string }) {
  const patch = (p: Partial<MachineSection>) => onChange({ ...section, ...p } as MachineSection);
  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: '4px' }}>
      <Seg
        value={section.kind}
        testId={`${prefix}-kind`}
        options={[
          { value: 'solid_box', label: 'solid' },
          { value: 'hollow_box', label: 'hollow' },
          { value: 'composite_box', label: 'composite' },
        ]}
        onChange={(k) => onChange(defaultSection(k))}
      />
      {section.kind === 'solid_box' && (
        <>
          <Field label="width" value={section.w ?? 40} onChange={(v) => patch({ w: v })} min={1} unit="mm" testId={`${prefix}-w`} />
          <Field label="depth" value={section.h ?? 80} onChange={(v) => patch({ h: v })} min={1} unit="mm" testId={`${prefix}-h`} />
        </>
      )}
      {section.kind === 'hollow_box' && (
        <>
          <Field label="outer w" value={section.outer?.[0] ?? 40} onChange={(v) => patch({ outer: [v, section.outer?.[1] ?? 80] })} min={1} unit="mm" testId={`${prefix}-ow`} />
          <Field label="outer h" value={section.outer?.[1] ?? 80} onChange={(v) => patch({ outer: [section.outer?.[0] ?? 40, v] })} min={1} unit="mm" testId={`${prefix}-oh`} />
          <Field label="inner w" value={section.inner?.[0] ?? 30} onChange={(v) => patch({ inner: [v, section.inner?.[1] ?? 70] })} min={0} unit="mm" testId={`${prefix}-iw`} />
          <Field label="inner h" value={section.inner?.[1] ?? 70} onChange={(v) => patch({ inner: [section.inner?.[0] ?? 30, v] })} min={0} unit="mm" testId={`${prefix}-ih`} />
        </>
      )}
      {section.kind === 'composite_box' && (
        <>
          <Field label="outer w" value={section.outer?.[0] ?? 100} onChange={(v) => patch({ outer: [v, section.outer?.[1] ?? 140] })} min={1} unit="mm" testId={`${prefix}-ow`} />
          <Field label="outer h" value={section.outer?.[1] ?? 140} onChange={(v) => patch({ outer: [section.outer?.[0] ?? 100, v] })} min={1} unit="mm" testId={`${prefix}-oh`} />
          <Field label="wall" value={section.wall ?? 3} onChange={(v) => patch({ wall: v })} min={0.5} unit="mm" testId={`${prefix}-wall`} />
          <Field label="wall E" value={(section.wall_e ?? 200000) / 1000} onChange={(v) => patch({ wall_e: v * 1000 })} min={1} unit="GPa" testId={`${prefix}-we`} />
          <Field label="fill E" value={(section.fill_e ?? 35000) / 1000} onChange={(v) => patch({ fill_e: v * 1000 })} min={1} unit="GPa" testId={`${prefix}-fe`} />
          <Field label="fill ρ" value={section.fill_rho ?? 2.3} onChange={(v) => patch({ fill_rho: v })} min={0.5} unit="g/cm³" testId={`${prefix}-fr`} />
        </>
      )}
    </div>
  );
}

function BeamEditor({ beam, onChange, prefix, title }: { beam: MachineBeam; onChange: (b: MachineBeam) => void; prefix: string; title: string }) {
  const [open, setOpen] = useState(false);
  const patch = (p: Partial<MachineBeam>) => onChange({ ...beam, ...p });
  return (
    <div style={{ border: '1px solid var(--line)', borderRadius: '6px', padding: '6px' }}>
      <button class="btn ghost small" style={{ width: '100%', justifyContent: 'space-between' }} onClick={() => setOpen(!open)} data-testid={`${prefix}-toggle`}>
        <span>{title}</span><span>{open ? '▾' : '▸'}</span>
      </button>
      {open && (
        <div style={{ display: 'flex', flexDirection: 'column', gap: '4px', marginTop: '6px' }}>
          <Field label="length" value={beam.length_mm} onChange={(v) => patch({ length_mm: v })} min={10} unit="mm" testId={`${prefix}-len`} />
          <Field label="E" value={beam.e_mpa / 1000} onChange={(v) => patch({ e_mpa: v * 1000 })} min={1} unit="GPa" testId={`${prefix}-e`} />
          <Field label="ρ" value={beam.rho_g_cm3} onChange={(v) => patch({ rho_g_cm3: v })} min={0.5} unit="g/cm³" testId={`${prefix}-rho`} />
          <Field label="count" value={beam.count ?? 1} onChange={(v) => patch({ count: Math.max(1, Math.round(v)) })} min={1} integer testId={`${prefix}-count`} />
          <SectionFields section={beam.section} onChange={(s) => patch({ section: s })} prefix={prefix} />
        </div>
      )}
    </div>
  );
}

const card: preact.JSX.CSSProperties = { background: 'var(--panel-2)', border: '1px solid var(--line)', borderRadius: '8px', padding: '10px' };
const h3: preact.JSX.CSSProperties = { fontSize: '12px', fontWeight: 700, margin: '0 0 8px', color: 'var(--text)' };

export function MachineTwinWorkbenchModal() {
  const { ui: u } = useApp();
  const [plant, setPlant] = useState<MachinePlant | null>(null);
  const [tool, setTool] = useState<MachineTool>(DEFAULT_TOOL);
  const [cutting, setCutting] = useState<MachineCutting>(DEFAULT_CUTTING);
  const [thermal, setThermal] = useState<MachineThermalState | null>(null);
  const [modelError, setModelError] = useState(0.15);
  const [gcode, setGcode] = useState('');
  const [gcodeName, setGcodeName] = useState('');
  const [result, setResult] = useState<MachineTwinResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const czRef = useRef<HTMLCanvasElement | null>(null);
  const cxRef = useRef<HTMLCanvasElement | null>(null);
  const cyRef = useRef<HTMLCanvasElement | null>(null);
  const deflRef = useRef<HTMLCanvasElement | null>(null);
  const residRef = useRef<HTMLCanvasElement | null>(null);
  const fileRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    if (!u.machineTwinOpen) return;
    let cancelled = false;
    (async () => {
      setBusy(true);
      setError(null);
      try {
        const p = machineTwinDefaultPlantWasm();
        const tp = await loadPresetToolpath(u.machineTwinPreset);
        if (cancelled) return;
        setPlant(p);
        setGcode(tp);
        setGcodeName(`${u.machineTwinPreset} toolpath`);
      } catch (e) {
        if (!cancelled) setError(`Preset load failed: ${e instanceof Error ? e.message : String(e)}`);
      } finally {
        if (!cancelled) setBusy(false);
      }
    })();
    return () => { cancelled = true; };
  }, [u.machineTwinOpen, u.machineTwinPreset]);

  useEffect(() => {
    if (!plant || !gcode) return;
    try {
      const r = solveMachineTwinWasm(plant, tool, cutting, gcode, modelError, 31, 31, thermal);
      setResult(r);
      setError(null);
    } catch (e) {
      setError(`Solve failed: ${e instanceof Error ? e.message : String(e)}`);
    }
  }, [plant, tool, cutting, gcode, modelError, thermal]);

  useEffect(() => {
    if (!result) return;
    if (czRef.current) drawComplianceMap(czRef.current, result.compliance_map);
    if (cxRef.current) drawComplianceMap(cxRef.current, result.compliance_map_x);
    if (cyRef.current) drawComplianceMap(cyRef.current, result.compliance_map_y);
    const env = (plant?.envelope_mm.slice(0, 2) as [number, number]) || [600, 600];
    if (deflRef.current) drawToolpathField(deflRef.current, result, 'deflection_um', env);
    if (residRef.current) drawToolpathField(residRef.current, result, 'residual_um', env);
  }, [result, plant]);

  if (!u.machineTwinOpen) return null;

  const importToolpath = async (file: File) => {
    setGcode(await file.text());
    setGcodeName(file.name);
  };
  const setPlantField = (fn: (p: MachinePlant) => void) => {
    if (!plant) return;
    const next = structuredClone(plant);
    fn(next);
    setPlant(next);
  };
  const canvasStyle: preact.JSX.CSSProperties = { width: '150px', height: '150px', borderRadius: '4px', border: '1px solid var(--line)' };
  const mapCard = (title: string, ref: preact.RefObject<HTMLCanvasElement>, testid: string, range?: [number, number]) => (
    <div style={card}>
      <div style={{ ...h3, fontSize: '11px' }}>{title}</div>
      <canvas ref={ref} width={150} height={150} data-testid={testid} style={canvasStyle} />
      {range && <div style={{ fontSize: '9.5px', color: 'var(--text-3)', marginTop: '3px' }}>{range[0].toFixed(3)}–{range[1].toFixed(3)} µm/N</div>}
    </div>
  );

  return (
    <div class="modal-backdrop" data-testid="machine-twin-workbench-modal"
      onClick={(e) => { if (e.target === e.currentTarget) closeMachineTwinWorkbench(); }}
      style={{ position: 'fixed', inset: 0, background: 'rgba(5,8,15,0.78)', backdropFilter: 'blur(4px)', zIndex: 1200, display: 'flex', alignItems: 'center', justifyContent: 'center', padding: '12px' }}>
      <div class="modal-card" style={{ width: 'min(1320px, 98vw)', maxHeight: '94vh', background: 'var(--panel)', color: 'var(--text)', border: '1px solid var(--line-strong)', borderRadius: '10px', display: 'flex', flexDirection: 'column', overflow: 'hidden', boxShadow: '0 24px 60px rgba(0,0,0,0.65)' }}>
        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: '10px', padding: '10px 14px', borderBottom: '1px solid var(--line)', background: 'var(--panel-2)', flexWrap: 'wrap' }}>
          <span style={{ fontWeight: 700, fontSize: '14px' }}>🏭 CNC Machine Twin — machine model + deflection compensation</span>
          <div style={{ display: 'flex', gap: '8px', alignItems: 'center' }}>
            <select data-testid="machine-twin-preset-select" value={u.machineTwinPreset}
              style={{ background: 'var(--panel)', color: 'var(--text)', border: '1px solid var(--line)', borderRadius: '4px', padding: '3px 6px', fontSize: '11px' }}
              onChange={(e) => ui.set('machineTwinPreset', (e.target as HTMLSelectElement).value)}>
              {PRESETS.map((p) => <option key={p.id} value={p.id}>{p.label}</option>)}
            </select>
            <button class="btn small" data-testid="machine-twin-import-btn" onClick={() => fileRef.current?.click()}>📂 Import toolpath</button>
            <button class="btn small" onClick={closeMachineTwinWorkbench} data-testid="machine-twin-close">✕ Close</button>
          </div>
        </div>

        {error && (
          <div role="alert" data-testid="machine-twin-error" data-kind="results"
            style={{ margin: '10px 12px 0', padding: '8px 12px', background: 'rgba(244,63,94,0.15)', border: '1px solid var(--danger)', borderRadius: '6px', color: 'var(--danger)', fontSize: '12px' }}>
            {error}
          </div>
        )}

        <div style={{ display: 'flex', gap: '12px', padding: '12px', overflow: 'auto' }}>
          {/* Setup panel */}
          <div style={{ width: '300px', flexShrink: 0, display: 'flex', flexDirection: 'column', gap: '10px' }}>
            <div style={card}>
              <div style={h3}>Machine: {plant?.name ?? 'loading…'}</div>
              {plant && (
                <div style={{ display: 'flex', flexDirection: 'column', gap: '6px' }}>
                  <Field label="envelope X" value={plant.envelope_mm[0]} onChange={(v) => setPlantField((p) => { p.envelope_mm[0] = v; })} min={10} unit="mm" testId="mt-env-x" />
                  <Field label="envelope Y" value={plant.envelope_mm[1]} onChange={(v) => setPlantField((p) => { p.envelope_mm[1] = v; })} min={10} unit="mm" testId="mt-env-y" />
                  <BeamEditor title="X bridge" prefix="mt-xbridge" beam={plant.gantry.x_bridge} onChange={(b) => setPlantField((p) => { p.gantry.x_bridge = b; })} />
                  <BeamEditor title="Y beams" prefix="mt-ybeam" beam={plant.gantry.y_beams} onChange={(b) => setPlantField((p) => { p.gantry.y_beams = b; })} />
                  <Field label="Z-ram stiffness" value={plant.gantry.z_ram_stiffness_n_um} onChange={(v) => setPlantField((p) => { p.gantry.z_ram_stiffness_n_um = v; })} min={1} unit="N/µm" testId="mt-zram" />
                  <Field label="rail stiffness" value={plant.rails.stiffness_n_um} onChange={(v) => setPlantField((p) => { p.rails.stiffness_n_um = v; })} min={1} unit="N/µm" testId="mt-rail" />
                  <Field label="rail blocks" value={plant.rails.blocks_in_path} onChange={(v) => setPlantField((p) => { p.rails.blocks_in_path = Math.max(1, Math.round(v)); })} min={1} integer testId="mt-blocks" />
                  <Field label="screw root dia" value={plant.screws.root_dia_mm} onChange={(v) => setPlantField((p) => { p.screws.root_dia_mm = v; })} min={1} unit="mm" testId="mt-screw" />
                  <Field label="spindle mass" value={plant.spindle.mass_kg} onChange={(v) => setPlantField((p) => { p.spindle.mass_kg = v; })} min={0.1} unit="kg" testId="mt-spindle" />
                </div>
              )}
            </div>
            <div style={card}>
              <div style={h3}>Tool</div>
              <div style={{ display: 'flex', flexDirection: 'column', gap: '5px' }}>
                <Field label="diameter" value={tool.diameter_mm} onChange={(v) => setTool({ ...tool, diameter_mm: v })} min={0.1} unit="mm" testId="mt-tool-d" />
                <Field label="stickout" value={tool.stickout_mm} onChange={(v) => setTool({ ...tool, stickout_mm: v })} min={1} unit="mm" testId="mt-tool-l" />
                <Field label="E" value={tool.e_mpa / 1000} onChange={(v) => setTool({ ...tool, e_mpa: v * 1000 })} min={1} unit="GPa" testId="mt-tool-e" />
              </div>
            </div>
            <div style={card}>
              <div style={h3}>Cutting</div>
              <div style={{ display: 'flex', flexDirection: 'column', gap: '5px' }}>
                <Field label="Kc" value={cutting.kc_mpa} onChange={(v) => setCutting({ ...cutting, kc_mpa: v })} min={1} unit="MPa" testId="mt-kc" />
                <Field label="ap (lateral)" value={cutting.ap_mm} onChange={(v) => setCutting({ ...cutting, ap_mm: v })} min={0.01} unit="mm" testId="mt-ap" />
                <Field label="fz" value={cutting.fz_mm} onChange={(v) => setCutting({ ...cutting, fz_mm: v })} min={0.001} unit="mm" testId="mt-fz" />
              </div>
            </div>
            <div style={card}>
              <div style={h3}>Thermal loop (simulated)</div>
              <label style={{ display: 'flex', alignItems: 'center', gap: '6px', fontSize: '11px', marginBottom: '6px' }}>
                <input type="checkbox" checked={thermal !== null} data-testid="mt-thermal-enable"
                  onChange={(e) => setThermal((e.target as HTMLInputElement).checked ? { spindle_c: 25, gantry_c: 25, bed_c: 25, screw_c: 25, reference_c: 20 } : null)} />
                <span style={{ color: 'var(--text-2)' }}>enable thermistor drift</span>
              </label>
              {thermal && (
                <div style={{ display: 'flex', flexDirection: 'column', gap: '5px' }}>
                  <Field label="spindle" value={thermal.spindle_c} onChange={(v) => setThermal({ ...thermal, spindle_c: v })} unit="°C" testId="mt-t-spindle" />
                  <Field label="gantry" value={thermal.gantry_c} onChange={(v) => setThermal({ ...thermal, gantry_c: v })} unit="°C" testId="mt-t-gantry" />
                  <Field label="bed" value={thermal.bed_c} onChange={(v) => setThermal({ ...thermal, bed_c: v })} unit="°C" testId="mt-t-bed" />
                  <Field label="reference" value={thermal.reference_c ?? 20} onChange={(v) => setThermal({ ...thermal, reference_c: v })} unit="°C" testId="mt-t-ref" />
                </div>
              )}
            </div>
            <div style={card}>
              <div style={h3}>Model</div>
              <Field label="calibration error" value={modelError * 100} onChange={(v) => setModelError(v / 100)} min={0} max={50} unit="%" testId="mt-model-error" />
              <div style={{ fontSize: '10px', color: 'var(--text-3)', marginTop: '6px' }}>Toolpath: {gcodeName || 'none'} {busy && '(loading…)'}</div>
              <input ref={fileRef} type="file" accept=".gcode,.nc,.txt" style={{ display: 'none' }} data-testid="machine-twin-file-input"
                onChange={(e) => { const f = (e.target as HTMLInputElement).files?.[0]; if (f) void importToolpath(f); }} />
            </div>
          </div>

          {/* Post-processing viz */}
          <div style={{ flex: 1, display: 'flex', flexDirection: 'column', gap: '12px', minWidth: 0 }}>
            {result && (
              <div style={{ ...card, display: 'flex', gap: '16px', flexWrap: 'wrap', alignItems: 'center' }} data-testid="machine-twin-stats">
                <div><b style={{ fontSize: '13px' }}>Uncompensated</b><div style={{ fontSize: '11px', color: 'var(--text-2)' }}>RMS {result.stats.uncomp_rms_um.toFixed(1)} µm · max {result.stats.uncomp_max_um.toFixed(1)}</div></div>
                <div><b style={{ fontSize: '13px', color: 'var(--ok)' }}>Compensated</b><div style={{ fontSize: '11px', color: 'var(--text-2)' }}>RMS {result.stats.comp_rms_um.toFixed(1)} µm · max {result.stats.comp_max_um.toFixed(1)}</div></div>
                <div><b style={{ fontSize: '13px', color: 'var(--ok)' }}>{result.stats.improvement_pct.toFixed(0)}% reduction</b><div style={{ fontSize: '11px', color: 'var(--text-2)' }}>{result.stats.n_cutting} cutting pts</div></div>
                {result.thermal_peak_um > 0 && <div><b style={{ fontSize: '13px', color: 'var(--warn)' }}>Thermal</b><div style={{ fontSize: '11px', color: 'var(--text-2)' }}>peak {result.thermal_peak_um.toFixed(1)} µm</div></div>}
                <div style={{ fontSize: '10px', color: 'var(--text-3)' }}>floor: microstep ~{result.residual_floor_um.toFixed(1)} µm + backlash + model error</div>
              </div>
            )}
            <div style={{ display: 'flex', gap: '10px', flexWrap: 'wrap' }}>
              {result && mapCard('Compliance Z (µm/N)', czRef, 'machine-twin-compliance-map', [result.compliance_map.min, result.compliance_map.max])}
              {result && mapCard('Compliance X', cxRef, 'machine-twin-compliance-map-x', [result.compliance_map_x.min, result.compliance_map_x.max])}
              {result && mapCard('Compliance Y', cyRef, 'machine-twin-compliance-map-y', [result.compliance_map_y.min, result.compliance_map_y.max])}
              {result && mapCard('Deflection field', deflRef, 'machine-twin-deflection-field')}
              {result && mapCard('Residual map', residRef, 'machine-twin-residual-map')}
            </div>
            {result && (
              <div style={{ display: 'flex', gap: '12px', flexWrap: 'wrap' }}>
                <div style={{ ...card, flex: 1, minWidth: '260px' }}>
                  <div style={h3}>Estimated modes (FRF — tap-test pending)</div>
                  <table style={{ fontSize: '11px', width: '100%', borderCollapse: 'collapse' }}>
                    <tbody>
                      {result.modes.map((m) => (
                        <tr key={m.name}><td style={{ padding: '2px 4px', color: 'var(--text-2)' }}>{m.name}</td><td style={{ padding: '2px 4px', textAlign: 'right' }}>{m.freq_hz.toFixed(0)} Hz</td></tr>
                      ))}
                    </tbody>
                  </table>
                </div>
                <div style={{ ...card, flex: 1, minWidth: '260px' }}>
                  <div style={h3}>Three nested compensation loops</div>
                  <div style={{ fontSize: '11px', display: 'flex', flexDirection: 'column', gap: '4px' }}>
                    <div>① Pre-compensation: <span style={{ color: 'var(--ok)' }}>{result.loops.precomp}</span></div>
                    <div>② Thermal: <span style={{ color: thermal ? 'var(--ok)' : 'var(--warn)' }}>{result.loops.thermal}</span></div>
                    <div>③ Capacitance: <span style={{ color: 'var(--warn)' }}>{result.loops.capacitance}</span></div>
                  </div>
                  <div style={{ fontSize: '10px', color: 'var(--text-3)', marginTop: '6px' }}>Duet: slow G10 work-offset OK; no kHz override → chatter avoided (SLD), not dynamically corrected.</div>
                </div>
              </div>
            )}
            <div style={{ fontSize: '10px', color: 'var(--text-3)' }}>
              Model-accuracy-limited SIMULATION (no machine cut). Assumptions: Kc, epoxy-granite E, tool E, rail contact, CTE — measure (Tier 4) to validate. Deep link: ?machine-twin=exokey-clamp.
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}