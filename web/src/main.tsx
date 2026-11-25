import { render } from 'preact';
import './styles.css';
import { App } from './app/App';
import { loadWasm, pick } from './doc/wasm';
import { installShortcuts, EXAMPLES, openText, viewApi } from './app/commands';
import { LENSES, Store, store, type Lens } from './doc/store';
import { resolveSheetByQuerySlug } from './doc/literate-fsm';
import {
  getWorkspaceSyncState,
  pushWorkspaceSnapshot,
  resolveConflictAcceptRemote,
  resolveConflictKeepLocal,
  startWorkspaceSync,
} from './doc/workspace-sync';
import { apiUrl, ui } from './app/ui';
import { analysis } from './app/analysis';
import { liveViewport } from './app/ViewportHost';
// Core 6-lens spine registers its overlays/inspectors/tree sections; optional workbenches load lazily.
import './app/setup';
import './app/results';
import './app/fill';
import './app/make';
import './app/view-opacity';
import './app/view-clip';
import './app/theory';

function openDeepLinkedExampleFromUrl(): boolean {
  if (typeof window === 'undefined') return false;
  const params = new URLSearchParams(window.location.search);
  const rawSlug = params.get('example') ?? params.get('sheet');
  if (!rawSlug) return false;
  const sheet = resolveSheetByQuerySlug(rawSlug);
  const ex = !sheet
    ? EXAMPLES.find((e) => e.id.toLowerCase() === rawSlug.trim().replace(/\.fsm$/i, '').toLowerCase())
    : null;
  if (!sheet && !ex) return false;

  const ok = sheet
    ? openText(sheet.starterFsm, sheet.starterFsmName)
    : openText(ex!.text, `${ex!.id}.fsm`);
  if (!ok) return false;

  const matParam = params.get('material')?.trim();
  if (matParam) {
    const knownCustom = (store.doc.custom_materials ?? []).some((m) => m.id === matParam);
    if (knownCustom) {
      store.transact(`Set material ${matParam}`, (d) => {
        d.material = matParam;
      });
    }
  }

  if (sheet) {
    ui.set('tutorialSheetId', sheet.id);
    ui.set('tutorialContentsOpen', false);
    if (sheet.opensSystemsWorkbench) {
      ui.set('systemsOpen', true);
    }
  }

  const lensParam = params.get('lens')?.trim().toLowerCase();
  const validLens = LENSES.find((l) => l.id === lensParam)?.id as Lens | undefined;
  if (validLens) {
    store.setLens(validLens);
  } else {
    const d = store.doc;
    const hasStudy =
      d.regions.length > 0 ||
      d.supports.length > 0 ||
      d.loads.length > 0 ||
      d.temperatures.length > 0 ||
      (d.contacts?.length ?? 0) > 0 ||
      d.convections.length > 0 ||
      d.heat_fluxes.length > 0;
    const hasAsserts = (sheet?.asserts?.length ?? 0) > 0 || (d.asserts?.length ?? 0) > 0;
    store.setLens(hasStudy ? (hasAsserts ? 'results' : 'setup') : 'shape');
  }
  return true;
}

async function main() {
  await loadWasm();
  if (!openDeepLinkedExampleFromUrl()) {
    const saved = Store.restore();
    if (saved) store.load(saved);
  }
  installShortcuts();
  startWorkspaceSync({
    resolveUrl: apiUrl,
    onNotify: (msg, kind) => ui.notify(msg, kind),
  });
  // Expose internals for automation (headless tests drive the UI and read results through it).
  (window as unknown as { fieldsmith: Record<string, unknown> }).fieldsmith = {
    store,
    ui,
    analysis,
    view: viewApi,
    workspaceSync: {
      getState: getWorkspaceSyncState,
      push: pushWorkspaceSnapshot,
      acceptRemote: resolveConflictAcceptRemote,
      keepLocal: resolveConflictKeepLocal,
    },
    /** Ray from the live camera through a client pixel, into the document. */
    pickAt: (x: number, y: number) => {
      const vp = liveViewport;
      if (!vp) return null;
      const r = vp.ray(x, y);
      return pick(store.doc, r.origin, r.dir);
    },
  };
  render(<App />, document.getElementById('app')!);
}

main().catch((e) => {
  document.body.textContent = `Fieldsmith failed to start: ${e instanceof Error ? e.message : String(e)}`;
  console.error(e);
});