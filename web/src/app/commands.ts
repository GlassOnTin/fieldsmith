// Every user action, in one registry: the command palette, keyboard shortcuts and menus all use it.
import { store, LENSES } from '../doc/store';
import type { Lens } from '../doc/store';
import { findNode, emptyDocument, allIds, walk } from '../doc/types';
import type { Document, Vec3 } from '../doc/types';
import { parseFsm, printFsm, loadFsmz, saveFsmz, meshHydrated } from '../doc/wasm';
import { meshcache, cacheSidecar, docMeshHashes } from '../doc/meshcache';
import { SHAPE_TYPES, duplicateNode, groupNode, insertNode, newNode, nudgeNode, removeNode } from '../doc/ops';
import type { ShapeType } from '../doc/ops';
import { pruneConsumers } from '../doc/param';
import { analysis } from './analysis';
import { ui } from './ui';
import { FIXINGS_CATALOGUE } from '../doc/fixings-catalog';
import {
  openAntennaWorkbenchModal,
  openChannelProfileModal,
  openCoordMappingModal,
  openFixingsCatalogueModal,
  openFreeSurfaceModal,
  openMachineTwinWorkbenchModal,
  openSketchWorkbenchModal,
  toggleTutorialsDrawer,
} from './modal-launchers';
import bracketFsm from '../../../examples/bracket.fsm?raw';
import bracketThermalFsm from '../../../examples/bracket-thermal.fsm?raw';
import bracketFilledFsm from '../../../examples/bracket-filled.fsm?raw';
import boxCylFsm from '../../../examples/box-minus-cylinder.fsm?raw';

export interface Command {
  id: string;
  group: string;
  label: string;
  /** Display form of the shortcut, e.g. "Ctrl Z". */
  keys?: string;
  enabled?: () => boolean;
  run: () => void;
}

/** Hooks the viewport registers so commands can drive the camera. */
export const viewApi = {
  fit: (_animate?: boolean) => {},
  view: (_dir: Vec3, _up?: Vec3) => {},
  /** A sensible insertion point for new shapes (on the ground under the view target). */
  insertionPoint: (): Vec3 => [0, 0, 0],
  /** Project a model point (mm) to client pixel coordinates. */
  project: (_p: Vec3): { x: number; y: number } => ({ x: 0, y: 0 }),
  /** Gizmo handle under the pointer ('X', 'XY', …) or null. */
  gizmoAxis: (): string | null => null,
};

export const EXAMPLES: { id: string; label: string; text: string; fsmPath: string }[] = [
  { id: 'bracket', label: 'L-bracket (the bracket test)', text: bracketFsm, fsmPath: 'examples/bracket.fsm' },
  {
    id: 'bracket-thermal',
    label: 'L-bracket heated mount (thermal case)',
    text: bracketThermalFsm,
    fsmPath: 'examples/bracket-thermal.fsm',
  },
  {
    id: 'bracket-filled',
    label: 'L-bracket with stress-graded Gyroid infill',
    text: bracketFilledFsm,
    fsmPath: 'examples/bracket-filled.fsm',
  },
  {
    id: 'box-minus-cylinder',
    label: 'Box minus cylinder',
    text: boxCylFsm,
    fsmPath: 'examples/box-minus-cylinder.fsm',
  },
];

function selectedNodeId(): string | null {
  const s = store.selection;
  return s && s.kind === 'node' && findNode(store.doc, s.id) ? s.id : null;
}

export function addShape(type: ShapeType, opts: { at?: Vec3; op?: 'add' | 'subtract' | 'intersect'; inside?: string } = {}) {
  let id = '';
  const label = SHAPE_TYPES.find((s) => s.type === type)?.label ?? type;
  store.transact(`Add ${label.toLowerCase()}`, (d) => {
    const at = opts.at ?? viewApi.insertionPoint();
    const n = newNode(d, type, at, opts.op ?? 'add');
    if (type !== 'group') n.transform.translate = [at[0], at[1], at[2] + halfHeight(n.kind)];
    id = n.id;
    const sel = opts.inside ?? selectedNodeId();
    const target = sel ? findNode(d, sel) : null;
    insertNode(d, n, sel, !!target && target.kind.type === 'group' && !!opts.inside);
  });
  store.select({ kind: 'node', id });
  ui.set('menu', null);
  if (typeof window !== 'undefined' && window.innerWidth <= 900) {
    ui.set('treeOpen', false);
    ui.set('inspOpen', true);
  }
  return id;
}

function halfHeight(k: ReturnType<typeof newNode>['kind']): number {
  switch (k.type) {
    case 'box':
      return k.size[2] / 2;
    case 'cylinder':
      return k.height / 2;
    case 'sphere':
      return k.radius;
    case 'capsule':
      return k.radius + k.length / 2;
    case 'torus':
      return k.minor;
    case 'extrude':
      return k.height / 2;
    default:
      return 0;
  }
}

export function openText(text: string, fileName?: string): boolean {
  const r = parseFsm(text);
  if ('error' in r) {
    ui.notify(`${fileName ?? 'File'}, line ${r.error.line}: ${r.error.message}`, 'error', 8000);
    return false;
  }
  store.load(r.ok);
  ui.notify(`Opened ${fileName ?? r.ok.name}`);
  // A text .fsm never carries grid data; say so when meshes are in it so the reader knows
  // why they may appear hollow until the .fsmz sidecar is opened.
  const missing = docMeshHashes(r.ok).filter((h) => !meshHydrated(h) && !meshcache.has(h));
  if (missing.length) {
    ui.notify(
      `${missing.length} imported mesh${missing.length === 1 ? ' has' : 'es have'} no grid loaded — open its .fsmz sidecar (File → Open) to see and solve it`,
      'info',
      10000,
    );
  }
  return true;
}

/** Open a `.fsmz` sidecar: the document plus its hydrated grids. */
export function openFsmz(bytes: Uint8Array, fileName?: string): boolean {
  try {
    const { doc, manifest } = loadFsmz(bytes);
    store.load(doc);
    const missing = cacheSidecar(store.doc, manifest);
    if (missing.length) {
      ui.notify(`${missing.length} grid${missing.length === 1 ? ' was' : 's were'} not hydrated (${missing.join(', ')})`, 'error', 8000);
      return false;
    }
    ui.notify(
      `Opened ${fileName ?? doc.name} — ${manifest.meshes.length} mesh grid${manifest.meshes.length === 1 ? '' : 's'}`,
    );
    return true;
  } catch (e) {
    ui.notify(`${fileName ?? 'File'}: ${e instanceof Error ? e.message : String(e)}`, 'error', 8000);
    return false;
  }
}

/** A document opened from a file lands on a lens that fits its content: an
 * analysable study opens in Setup so the engine auto-solves and the region rows
 * are visible; a bare shape opens in Shape. Open must not inherit the previous
 * document's lens — after New (Shape) a reopened study would otherwise sit in
 * Shape and never re-solve. */
function lensForOpenedDocument(doc: Document): Lens {
  const study =
    doc.regions.length > 0 ||
    doc.supports.length > 0 ||
    doc.loads.length > 0 ||
    doc.temperatures.length > 0 ||
    (doc.contacts ?? []).length > 0 ||
    (doc.convections ?? []).length > 0 ||
    (doc.heat_fluxes ?? []).length > 0;
  return study ? 'setup' : 'shape';
}

export function openFile() {
  const input = document.createElement('input');
  input.type = 'file';
  input.accept = '.fsm,.fsmz';
  input.onchange = async () => {
    const f = input.files?.[0];
    if (!f) return;
    const ok = f.name.toLowerCase().endsWith('.fsmz')
      ? openFsmz(new Uint8Array(await f.arrayBuffer()), f.name)
      : openText(await f.text(), f.name);
    if (ok) store.setLens(lensForOpenedDocument(store.doc));
  };
  input.click();
}

/** Import a GLB / STL / OBJ model into mesh nodes. Voxelisation runs in the analysis
 * worker's rayon pool; the spliced nodes reference grids held by the main-thread cache. */
export function importMeshCommand() {
  const input = document.createElement('input');
  input.type = 'file';
  input.accept = '.stl,.obj,.glb,.3mf';
  input.onchange = async () => {
    const f = input.files?.[0];
    if (!f) return;
    const bytes = new Uint8Array(await f.arrayBuffer());
    const lower = f.name.toLowerCase();
    const kind: 'glb' | 'stl' | 'obj' | '3mf' = lower.endsWith('.stl')
      ? 'stl'
      : lower.endsWith('.obj')
        ? 'obj'
        : lower.endsWith('.3mf')
          ? '3mf'
          : 'glb';
    try {
      const out = await analysis.importFile(bytes.buffer, kind, f.name, { ids: [...allIds(store.doc)] });
      if (!out.parts.length) {
        ui.notify('The file carries no visible solid part to import', 'error', 8000);
        return;
      }
      let first = '';
      store.transact('Import mesh', (d) => {
        for (const n of out.nodes) {
          d.root.push(n);
          first = first || n.id;
        }
      });
      if (first) store.select({ kind: 'node', id: first });
      const p = out.parts[0];
      ui.notify(
        `Imported ${out.parts.length} part${out.parts.length === 1 ? '' : 's'} in ${Math.round(out.ms)} ms — ${fmtCount(p.tris)} triangles, ${p.patches} patch${p.patches === 1 ? '' : 'es'}, ${p.open_edges} open edge${p.open_edges === 1 ? '' : 's'}, grid ${p.spacing} mm`,
        'info',
        6000,
      );
      viewApi.fit(false);
    } catch (e) {
      ui.notify(e instanceof Error ? e.message : String(e), 'error', 10000);
    }
  };
  input.click();
}

function fmtCount(n: number): string {
  return n.toLocaleString('en-GB');
}

/** Whether the document carries any mesh or extend node (drives .fsmz saves). */
export function hasMeshNodes(doc: Document): boolean {
  let any = false;
  walk(doc.root, (n) => {
    if (n.kind.type === 'mesh' || n.kind.type === 'extend') any = true;
  });
  return any;
}

export function fileNameBase(doc: Document): string {
  return doc.name.trim().toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '') || 'untitled';
}

export function fileName(doc: Document): string {
  return `${fileNameBase(doc)}.fsm`;
}

export function download(name: string, data: BlobPart, type: string) {
  const url = URL.createObjectURL(new Blob([data], { type }));
  const a = document.createElement('a');
  a.href = url;
  a.download = name;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 2000);
}

export function saveFile() {
  const doc = store.doc;
  const base = fileNameBase(doc);
  if (hasMeshNodes(doc)) {
    // The sidecar writer reads this context's registry, so hydrate the cache's grids in
    // first; anything still missing means the mesh was never imported here.
    for (const e of meshcache.entriesFor(doc)) meshcache.put(e);
    const missing = [...new Set(docMeshHashes(doc).filter((h) => !meshHydrated(h)))];
    if (missing.length) {
      ui.notify(
        `${missing.length} mesh grid${missing.length === 1 ? ' is' : 's are'} not loaded (${missing[0]}${missing.length > 1 ? ', …' : ''}) — re-import the mesh or open its .fsmz; saved as .fsm instead`,
        'info',
        10000,
      );
    } else {
      const bytes = saveFsmz(doc);
      download(`${base}.fsmz`, bytes.slice(), 'application/zip');
      ui.notify(`Saved ${base}.fsmz`);
      return;
    }
  }
  const text = printFsm(doc);
  download(`${base}.fsm`, text, 'text/plain');
  ui.notify(`Saved ${base}.fsm`);
}

export function newDocument() {
  ui.set('systemsOpen', false);
  ui.set('bodyAlpha', 1);
  ui.set('clip', { axis: 1, dir: 1, on: false, t: 0 });
  store.load(emptyDocument());
  store.setLens('shape');
  ui.notify('New document');
}

function deleteSelection() {
  const s = store.selection;
  if (!s) return;
  if (s.kind === 'node') {
    store.transact(`Delete ${s.id}`, (d) => {
      removeNode(d, s.id);
    });
  } else if (s.kind === 'region') {
    store.transact(`Delete ${s.id}`, (d) => {
      // The region and any statement on it go, so the expression reads on those
      // statements go too.
      const gone = new Set<string>([s.id]);
      for (const ct of d.contacts ?? []) if (ct.region === s.id) gone.add(ct.id);
      for (const l of d.loads) if (l.region === s.id) gone.add(l.id);
      for (const t of d.temperatures) if (t.region === s.id) gone.add(t.id);
      for (const c of d.convections) if (c.region === s.id) gone.add(c.id);
      for (const f of d.heat_fluxes) if (f.region === s.id) gone.add(f.id);
      d.regions = d.regions.filter((r) => r.id !== s.id);
      d.supports = d.supports.filter((r) => r.region !== s.id);
      d.contacts = (d.contacts ?? []).filter((r) => r.region !== s.id);
      d.loads = d.loads.filter((r) => r.region !== s.id);
      d.temperatures = d.temperatures.filter((r) => r.region !== s.id);
      d.convections = d.convections.filter((r) => r.region !== s.id);
      d.heat_fluxes = d.heat_fluxes.filter((r) => r.region !== s.id);
      if (d.fill) d.fill.protect = d.fill.protect.filter((r) => r !== s.id);
      pruneConsumers(d, gone);
    });
  } else if (s.kind === 'support') {
    store.transact(`Delete ${s.id}`, (d) => {
      d.supports = d.supports.filter((r) => r.id !== s.id);
    });
  } else if (s.kind === 'contact') {
    store.transact(`Delete ${s.id}`, (d) => {
      d.contacts = (d.contacts ?? []).filter((r) => r.id !== s.id);
      pruneConsumers(d, new Set([s.id]));
    });
  } else if (s.kind === 'load') {
    store.transact(`Delete ${s.id}`, (d) => {
      d.loads = d.loads.filter((r) => r.id !== s.id);
      pruneConsumers(d, new Set([s.id]));
    });
  } else if (s.kind === 'temperature') {
    store.transact(`Delete ${s.id}`, (d) => {
      d.temperatures = d.temperatures.filter((r) => r.id !== s.id);
      pruneConsumers(d, new Set([s.id]));
    });
  } else if (s.kind === 'convection') {
    store.transact(`Delete ${s.id}`, (d) => {
      d.convections = d.convections.filter((r) => r.id !== s.id);
      pruneConsumers(d, new Set([s.id]));
    });
  } else if (s.kind === 'heatflux') {
    store.transact(`Delete ${s.id}`, (d) => {
      d.heat_fluxes = d.heat_fluxes.filter((r) => r.id !== s.id);
      pruneConsumers(d, new Set([s.id]));
    });
  }
  store.select(null);
}

const hasNode = () => selectedNodeId() !== null;

export function commands(): Command[] {
  const list: Command[] = [
    { id: 'file.new', group: 'File', label: 'New document', run: newDocument },
    { id: 'file.importMesh', group: 'File', label: 'Import mesh (.stl / .obj / .glb / .3mf)…', run: importMeshCommand },
    { id: 'file.open', group: 'File', label: 'Open .fsm / .fsmz…', keys: 'Ctrl O', run: openFile },
    { id: 'file.save', group: 'File', label: 'Save as .fsm / .fsmz', keys: 'Ctrl S', run: saveFile },
    {
      id: 'file.editFsmSource',
      group: 'File',
      label: 'Edit live .fsm source…',
      keys: 'Ctrl E',
      run: () => ui.set('fsmDrawerOpen', !ui.fsmDrawerOpen),
    },
    ...EXAMPLES.map((e) => ({ id: `file.example.${e.id}`, group: 'File', label: `Open example: ${e.label}`, run: () => openText(e.text, `${e.id}.fsm`) })),
    { id: 'edit.undo', group: 'Edit', label: 'Undo', keys: 'Ctrl Z', enabled: () => store.canUndo(), run: () => store.undo() },
    { id: 'edit.redo', group: 'Edit', label: 'Redo', keys: 'Ctrl Shift Z', enabled: () => store.canRedo(), run: () => store.redo() },
    { id: 'edit.delete', group: 'Edit', label: 'Delete selection', keys: 'Del', enabled: () => !!store.selection, run: deleteSelection },
    {
      id: 'edit.duplicate',
      group: 'Edit',
      label: 'Duplicate shape',
      keys: 'Ctrl D',
      enabled: hasNode,
      run: () => {
        let id = '';
        store.transact('Duplicate', (d) => {
          id = duplicateNode(d, selectedNodeId()!)?.id ?? '';
        });
        if (id) store.select({ kind: 'node', id });
      },
    },
    {
      id: 'edit.rename',
      group: 'Edit',
      label: 'Rename selection',
      keys: 'F2',
      enabled: () => !!store.selection,
      run: () => ui.set('renaming', store.selection!.id),
    },
    {
      id: 'edit.suppress',
      group: 'Edit',
      label: 'Suppress / unsuppress shape',
      keys: 'H',
      enabled: hasNode,
      run: () => {
        const id = selectedNodeId()!;
        store.transact(`Toggle ${id}`, (d) => {
          const n = findNode(d, id);
          if (n) n.suppressed = !n.suppressed;
        });
      },
    },
    {
      id: 'edit.group',
      group: 'Edit',
      label: 'Group shape',
      keys: 'Ctrl G',
      enabled: hasNode,
      run: () => {
        let id = '';
        store.transact('Group', (d) => {
          id = groupNode(d, selectedNodeId()!)?.id ?? '';
        });
        if (id) store.select({ kind: 'node', id });
      },
    },
    {
      id: 'edit.up',
      group: 'Edit',
      label: 'Move shape up',
      keys: 'Alt ↑',
      enabled: hasNode,
      run: () => store.transact('Reorder', (d) => void nudgeNode(d, selectedNodeId()!, -1)),
    },
    {
      id: 'edit.down',
      group: 'Edit',
      label: 'Move shape down',
      keys: 'Alt ↓',
      enabled: hasNode,
      run: () => store.transact('Reorder', (d) => void nudgeNode(d, selectedNodeId()!, 1)),
    },
    {
      id: 'edit.deselect',
      group: 'Edit',
      label: 'Close modal / Clear selection / Exit Theory',
      keys: 'Esc',
      enabled: () =>
        Boolean(
          ui.fsmDrawerOpen ||
            ui.sketchOpen ||
            ui.fixingsOpen ||
            ui.antennaOpen ||
            ui.machineTwinOpen ||
            ui.channelProfileOpen ||
            ui.freeSurfaceOpen ||
            ui.coordMappingOpen ||
            ui.mcpSetupOpen ||
            ui.systemsOpen ||
            store.selection ||
            ui.tutorialsOpen ||
            store.lens === 'theory',
        ),
      run: () => {
        if (ui.fsmDrawerOpen) return ui.set('fsmDrawerOpen', false);
        if (ui.sketchOpen) return ui.set('sketchOpen', false);
        if (ui.fixingsOpen) return ui.set('fixingsOpen', false);
        if (ui.antennaOpen) return ui.set('antennaOpen', false);
        if (ui.machineTwinOpen) return ui.set('machineTwinOpen', false);
        if (ui.channelProfileOpen) return ui.set('channelProfileOpen', false);
        if (ui.freeSurfaceOpen) return ui.set('freeSurfaceOpen', false);
        if (ui.coordMappingOpen) return ui.set('coordMappingOpen', false);
        if (ui.mcpSetupOpen) return ui.set('mcpSetupOpen', false);
        if (ui.systemsOpen) return ui.set('systemsOpen', false);
        if (store.lens === 'theory') {
          store.setLens(store.previousNonTheoryLens);
          return;
        }
        if (store.selection && (!ui.tutorialsOpen || ui.tutorialMinimised || store.lens === 'setup')) {
          store.select(null);
          return;
        }
        if (ui.tutorialsOpen && !ui.tutorialMinimised) {
          ui.set('tutorialMinimised', true);
          return;
        }
        if (ui.tutorialsOpen && ui.tutorialMinimised) {
          ui.set('tutorialsOpen', false);
          ui.set('tutorialMinimised', false);
          return;
        }
        store.select(null);
      },
    },
    {
      id: 'sketch.open',
      group: 'Add',
      label: 'Open Parametric 2D Sketcher & Surface-Feature Engine…',
      run: () => openSketchWorkbenchModal(),
    },
    ...SHAPE_TYPES.map((s) => ({ id: `add.${s.type}`, group: 'Add', label: `Add ${s.label.toLowerCase()}`, keys: s.key ? `Shift ${s.key}` : undefined, run: () => void addShape(s.type) })),
    ...(['box', 'cylinder'] as const).map((t) => ({ id: `add.cut.${t}`, group: 'Add', label: `Cut with ${t}`, run: () => void addShape(t, { op: 'subtract' }) })),
    ...FIXINGS_CATALOGUE.map((f) => ({
      id: `add.fixing.${f.id}`,
      group: 'Add',
      label: `Add ${f.shortLabel} (attach to object & surface)…`,
      keys: f.isoStandard.split('/')[0].trim(),
      run: () => openFixingsCatalogueModal(f.id),
    })),
    {
      id: 'antenna.open',
      group: 'Systems',
      label: 'Open RF Antenna VNA / Smith Chart Workbench…',
      run: () => openAntennaWorkbenchModal(),
    },
    {
      id: 'machineTwin.open',
      group: 'Systems',
      label: 'Open CNC Machine Twin (machine model + deflection compensation)…',
      run: () => openMachineTwinWorkbenchModal(),
    },
    {
      id: 'systems.open',
      group: 'Systems',
      label: 'Open Coupled Multiphysics Systems Workbench…',
      run: () => ui.set('systemsOpen', true),
    },
    {
      id: 'channel.open',
      group: 'Physics & Solvers',
      label: 'Open 1D SDF Internal Channel Flow & Convection BC Operator…',
      run: () => openChannelProfileModal(),
    },
    {
      id: 'sph.open',
      group: 'Physics & Solvers',
      label: 'Open 3D Multi-Regime Free-Surface & Capillary Fluid Workbench…',
      run: () => openFreeSurfaceModal(),
    },
    {
      id: 'coord.open',
      group: 'Physics & Solvers',
      label: 'Open 1D–4D Coordinate Mappings & Pullback FEM Suite…',
      run: () => openCoordMappingModal(),
    },
    {
      id: 'tutorials.open',
      group: 'Help & Theory',
      label: 'Open Interactive Tutorials, Analytic Benchmarks & Case Studies (T1–T28 · A1–A25)',
      run: () => toggleTutorialsDrawer(),
    },
    {
      id: 'mcp.setup',
      group: 'Help & Theory',
      label: 'Open Fieldsmith MCP & REST API Setup Guide',
      run: () => ui.set('mcpSetupOpen', true),
    },
    { id: 'view.fit', group: 'View', label: 'Fit model in view', keys: 'F', run: () => viewApi.fit(true) },
    {
      id: 'view.toggleTree',
      group: 'View',
      label: 'Toggle left sidebar (Parts & Regions)',
      keys: '[',
      run: () => {
        if (typeof window !== 'undefined' && window.innerWidth <= 900) {
          ui.set('treeOpen', !ui.treeOpen);
        } else {
          ui.set('treeCollapsed', !ui.treeCollapsed);
        }
      },
    },
    {
      id: 'view.toggleInsp',
      group: 'View',
      label: 'Toggle right sidebar (Inspector)',
      keys: ']',
      run: () => {
        if (typeof window !== 'undefined' && window.innerWidth <= 900) {
          ui.set('inspOpen', !ui.inspOpen);
        } else {
          ui.set('inspCollapsed', !ui.inspCollapsed);
        }
      },
    },
    {
      id: 'view.toggleSidebars',
      group: 'View',
      label: 'Toggle sidebars (Clear 3D viewport)',
      keys: '\\',
      run: () => {
        if (ui.tutorialsOpen && !ui.tutorialMinimised) {
          ui.set('tutorialMinimised', true);
        }
        if (typeof window !== 'undefined' && window.innerWidth <= 900) {
          const anyOpen = ui.treeOpen || ui.inspOpen;
          ui.set('treeOpen', false);
          ui.set('inspOpen', false);
          const nextCollapsed = !anyOpen ? !(ui.vpHudCollapsed || ui.panelMinimized) : true;
          ui.set('vpHudCollapsed', nextCollapsed);
          ui.set('panelMinimized', nextCollapsed);
        } else {
          const bothCollapsed = ui.treeCollapsed && ui.inspCollapsed;
          ui.set('treeCollapsed', !bothCollapsed);
          ui.set('inspCollapsed', !bothCollapsed);
          ui.set('vpHudCollapsed', !bothCollapsed);
          ui.set('panelMinimized', !bothCollapsed);
        }
      },
    },
    { id: 'view.iso', group: 'View', label: 'Isometric view', keys: '0', run: () => viewApi.view([1, -1, 0.8]) },
    { id: 'view.top', group: 'View', label: 'Top view', keys: '7', run: () => viewApi.view([0, 0, 1], [0, 1, 0]) },
    { id: 'view.front', group: 'View', label: 'Front view', keys: '8', run: () => viewApi.view([0, -1, 0]) },
    { id: 'view.right', group: 'View', label: 'Right view', keys: '9', run: () => viewApi.view([1, 0, 0]) },
    { id: 'tool.move', group: 'Tool', label: 'Move tool', keys: 'W', run: () => ui.set('gizmo', 'translate') },
    { id: 'tool.rotate', group: 'Tool', label: 'Rotate tool', keys: 'E', run: () => ui.set('gizmo', 'rotate') },
    { id: 'tool.snap', group: 'Tool', label: 'Toggle snapping', keys: 'S', run: () => ui.set('snap', !ui.snap) },
    ...LENSES.map((l) => ({ id: `lens.${l.id}`, group: 'Lens', label: `${l.label} lens`, keys: l.key, run: () => store.setLens(l.id as Lens) })),
    { id: 'app.palette', group: 'Help', label: 'Command palette', keys: 'Ctrl K', run: () => ui.set('paletteOpen', true) },
  ];
  return list.concat(extraCommands.flatMap((f) => f()));
}

/** Later milestones register lens-specific commands here. */
export const extraCommands: (() => Command[])[] = [];

export function runCommand(id: string) {
  const c = commands().find((c) => c.id === id);
  if (c && (!c.enabled || c.enabled())) c.run();
}

/** Global keyboard shortcuts. Ignored while typing in an input. */
export function installShortcuts() {
  window.addEventListener('keydown', (e) => {
    const t = e.target as HTMLElement;
    const typing = t && (t.tagName === 'INPUT' || t.tagName === 'TEXTAREA' || t.tagName === 'SELECT' || t.isContentEditable);
    const ctrl = e.ctrlKey || e.metaKey;
    const k = e.key.toLowerCase();
    if (ctrl && k === 'k') {
      e.preventDefault();
      ui.set('paletteOpen', !ui.paletteOpen);
      return;
    }
    if (typing || ui.paletteOpen) return;
    const map: Record<string, string> = {};
    if (ctrl) {
      if (k === 'z' && e.shiftKey) map.k = 'edit.redo';
      else if (k === 'z') map.k = 'edit.undo';
      else if (k === 'y') map.k = 'edit.redo';
      else if (k === 's') map.k = 'file.save';
      else if (k === 'o') map.k = 'file.open';
      else if (k === 'd') map.k = 'edit.duplicate';
      else if (k === 'g') map.k = 'edit.group';
      else if (k === 'e') map.k = 'file.editFsmSource';
    } else if (e.altKey) {
      if (e.key === 'ArrowUp') map.k = 'edit.up';
      if (e.key === 'ArrowDown') map.k = 'edit.down';
    } else if (e.shiftKey) {
      const s = SHAPE_TYPES.find((s) => s.key && s.key.toLowerCase() === k);
      if (s) map.k = `add.${s.type}`;
    } else {
      const plain: Record<string, string> = {
        delete: 'edit.delete',
        backspace: 'edit.delete',
        f2: 'edit.rename',
        h: 'edit.suppress',
        escape: 'edit.deselect',
        f: 'view.fit',
        '[': 'view.toggleTree',
        ']': 'view.toggleInsp',
        '\\': 'view.toggleSidebars',
        '0': 'view.iso',
        '7': 'view.top',
        '8': 'view.front',
        '9': 'view.right',
        w: 'tool.move',
        e: 'tool.rotate',
        s: 'tool.snap',
      };
      LENSES.forEach((l) => (plain[l.key] = `lens.${l.id}`));
      if (plain[k]) map.k = plain[k];
    }
    if (map.k) {
      e.preventDefault();
      runCommand(map.k);
    }
  });
}
