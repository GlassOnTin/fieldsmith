// Machine Twin workbench presets: default tool / cutting params + lazy toolpath loading.
// The exokey clamp toolpath (~1 MB) is lazy-loaded (dynamic import) so it does not hit the wasm
// cold-load budget; it is fetched only when the preset is opened.

import type { MachineCutting, MachineTool } from '../../doc/wasm';

export const DEFAULT_TOOL: MachineTool = {
  diameter_mm: 2.0,
  stickout_mm: 10.0,
  e_mpa: 600_000, // carbide
  flutes: 2,
};

export const DEFAULT_CUTTING: MachineCutting = {
  kc_mpa: 900, // Al 6061 specific cutting energy (assumed; measure for the real twin)
  ap_mm: 0.5,
  fz_mm: 0.03,
  plunge_ap_mm: 1.0,
  plunge_fz_mm: 0.04,
};

export interface PresetMeta {
  id: string;
  label: string;
  description: string;
}

export const PRESETS: PresetMeta[] = [
  {
    id: 'exokey-clamp',
    label: 'exokey §4.2 G10 clamp (Ian’s Duet)',
    description:
      'Ian’s as-built home-made Duet gantry (epoxy-granite steel-box Y beams, 4080 Al X bridge) + the exokey §4.2 G10 double-ball clamp Op-1 toolpath (37k moves).',
  },
  {
    id: 'duet-6061-surfacing',
    label: '6061 fixture surfacing — zig-zag + Row 1 slot-ramp (2026-11-25)',
    description:
      'Measured 300×320 mm 6061-T6 pocket skim (⌀ 8×60 mm 3-flute DLC, 0.30 mm DOC, 11,000 RPM, 5.5 mm / 69% stepover): Row 1 100%-WOC linear X-ramp chatters; open-stepover rows cut silently; +X conventional rows show spindle-nod banding.',
  },
  {
    id: 'duet-6061-finish',
    label: '6061 fixture finish — unidirectional -X climb (0.05 mm skim)',
    description:
      'Unidirectional -X climb finish pass (op1c, 0.05 mm skim, 12,000 RPM, 5.0 mm stepover, lifted G0 return): eliminates both slot-ramp chatter and conventional spindle-nod shade banding.',
  },
];

/// Lazy-load a preset's toolpath G-code text (dynamic import keeps it out of the cold-load bundle).
export async function loadPresetToolpath(presetId: string): Promise<string> {
  if (presetId === 'exokey-clamp') {
    const mod = await import('./exokey-clamp-op1.gcode?raw');
    return (mod as { default: string }).default;
  }
  if (presetId === 'duet-6061-surfacing' || presetId === 'duet_6061_surfacing') {
    const mod = await import('./duet-6061-surfacing.gcode?raw');
    return (mod as { default: string }).default;
  }
  if (presetId === 'duet-6061-finish' || presetId === 'duet_6061_finish') {
    const mod = await import('./duet-6061-finish.gcode?raw');
    return (mod as { default: string }).default;
  }
  throw new Error(`unknown machine-twin preset: ${presetId}`);
}