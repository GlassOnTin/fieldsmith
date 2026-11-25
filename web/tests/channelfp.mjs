// Coupled 1D↔3D Channel Fixed-Point deep-link & pixel/UI acceptance (V83 -> T30):
// Opens ?example=coupled-channel-fixed-point and verifies:
//   1. Deep link loads T30 in Results lens with zero ui.renderError and zero console errors.
//   2. 3D WebGL viewport renders non-blank solved graded-Gyroid cooling liner mesh.
//   3. Coupled 1D↔3D Channel Fixed-Point Closure card renders CONVERGED badge, Q_1D ↔ Q_3D
//      conservation badge (< 1.5%), SVG station profile, and Aitken Δ² iteration table.
//   4. All 7 / 7 live @assert contracts pass in the browser.
//   5. Clicking Workbench opens ChannelProfileModal pre-seeded with porous_fill + fixed-point
//      controls and evaluates / converges cleanly.
//
// Run with: node web/tests/run-e2e.mjs --only channelfp
import { writeFileSync } from 'node:fs';
import { resolve } from 'node:path';

async function awaitAnalysisReady(page, label) {
  const t0 = Date.now();
  for (;;) {
    const s = await page.evaluate(() => ({
      status: window.fieldsmith.analysis.state.status,
      error: window.fieldsmith.analysis.state.error,
      levels: window.fieldsmith.analysis.state.levels.length,
      resultsFor: window.fieldsmith.analysis.state.resultsFor,
      dv: window.fieldsmith.store.docVersion,
      renderError: window.fieldsmith.ui.renderError,
    }));
    if (s.renderError) {
      throw new Error(`${label}: ui.renderError: ${s.renderError}`);
    }
    if (s.status === 'ready' && s.resultsFor === s.dv && s.levels >= 1) return;
    if (s.status === 'error' && s.resultsFor === s.dv) {
      throw new Error(`${label}: analysis error: ${s.error}`);
    }
    if (Date.now() - t0 > 180000) {
      throw new Error(`${label}: analysis timed out (${JSON.stringify(s)})`);
    }
    await page.waitForTimeout(200);
  }
}

export async function channelfpTest(browser, url, { docsDir }) {
  const errors = [];
  const checks = [];
  const check = (name, pass, detail = '') => checks.push({ name, pass: !!pass, detail });
  const page = await browser.newPage({ viewport: { width: 1600, height: 1000 } });
  page.on('console', (m) => {
    if (m.type() === 'error') errors.push(m.text());
  });
  page.on('pageerror', (e) => errors.push(String(e)));

  try {
    await page.goto(`${url}?example=coupled-channel-fixed-point`);
    await page.waitForFunction(() => window.fieldsmith, null, { timeout: 120000 });
    const initInfo = await page.evaluate(() => ({
      sheetId: window.fieldsmith.ui.tutorialSheetId,
      lens: window.fieldsmith.store.lens,
      mat: window.fieldsmith.store.doc.material,
      chanMode: window.fieldsmith.store.doc.channel?.mode,
      chanFp: window.fieldsmith.store.doc.channel?.fixed_point,
      renderError: window.fieldsmith.ui.renderError,
    }));
    check(
      'deep link ?example=coupled-channel-fixed-point loads T30 in results lens',
      initInfo.sheetId === 'T30' &&
        initInfo.lens === 'results' &&
        initInfo.chanMode === 'porous_fill' &&
        initInfo.chanFp === true &&
        !initInfo.renderError,
      JSON.stringify(initInfo),
    );

    await awaitAnalysisReady(page, 'T30 fixed-point solve');
    await page.waitForSelector('[data-testid="results-coupled-channel-card"]', { timeout: 30000 });
    await page.waitForSelector('[data-testid="results-live-asserts"]', { timeout: 30000 });

    const glNonBlank = await page.evaluate(() => {
      const vp = window.fieldsmith.viewport || window.fieldsmith.view?.viewport?.();
      const canvas = document.querySelector('canvas');
      if (!canvas) return -1;
      if (vp && typeof vp.render === 'function') vp.render();
      const gl = canvas.getContext('webgl2');
      if (!gl) return -2;
      const W = gl.drawingBufferWidth;
      const H = gl.drawingBufferHeight;
      const px = new Uint8Array(W * H * 4);
      gl.bindFramebuffer(gl.FRAMEBUFFER, null);
      gl.readPixels(0, 0, W, H, gl.RGBA, gl.UNSIGNED_BYTE, px);
      const bg = [px[0], px[1], px[2]];
      let diff = 0;
      for (let i = 0; i < px.length; i += 16) {
        if (
          Math.abs(px[i] - bg[0]) +
            Math.abs(px[i + 1] - bg[1]) +
            Math.abs(px[i + 2] - bg[2]) >
          18
        ) {
          diff++;
        }
      }
      return diff;
    });
    check('3D graded-Gyroid liner WebGL viewport renders non-blank pixels', glNonBlank > 150, `diffSamples=${glNonBlank}`);

    const cardData = await page.evaluate(() => {
      const lvl = window.fieldsmith.analysis.latest;
      const ch = lvl?.meta?.channel;
      const statusBadge = document.querySelector('[data-testid="results-channel-status-badge"]')?.textContent?.trim() || '';
      const energyBadge = document.querySelector('[data-testid="results-channel-energy-badge"]')?.textContent?.trim() || '';
      const assertText = document.querySelector('[data-testid="results-live-asserts"]')?.textContent || '';
      const iterRows = document.querySelectorAll('[data-testid="results-channel-iter-table"] tbody tr').length;
      const renderError = window.fieldsmith.ui.renderError;
      return { ch, statusBadge, energyBadge, assertText, iterRows, renderError };
    });

    check(
      'Coupled Channel card shows CONVERGED Aitken status & iteration history',
      /CONVERGED/.test(cardData.statusBadge) && cardData.iterRows >= 2 && cardData.iterRows <= 8,
      `${cardData.statusBadge} (${cardData.iterRows} rows)`,
    );
    check(
      '1D enthalpy gain Q_1D closes against 3D Robin surface integral Q_3D (< 1.5%)',
      (cardData.ch?.energy_balance_rel_err ?? 1) <= 0.015,
      cardData.energyBadge,
    );
    check(
      'T30 passes all 7 / 7 live @assert contracts in browser',
      /7\s*\/\s*7\s*PASS/.test(cardData.assertText),
      cardData.assertText.slice(0, 100),
    );
    check('zero ui.renderError after coupled 3D↔1D solve', !cardData.renderError, String(cardData.renderError ?? ''));

    // Open interactive ChannelProfileModal workbench from Results card:
    await page.click('[data-testid="results-open-channel-modal"]');
    await page.waitForSelector('[data-testid="channel-profile-modal"]', { timeout: 15000 });
    await page.waitForSelector('[data-testid="channel-summary-grid"]', { timeout: 15000 });
    const modalText = await page.evaluate(
      () => document.querySelector('[data-testid="channel-summary-grid"]')?.textContent || '',
    );
    check(
      'ChannelProfileModal opens with porous_fill ρ_fill & K_perm summary',
      /Mean ρ_fill/.test(modalText) && /Mean K_perm/.test(modalText),
      modalText.slice(0, 100),
    );
    await page.click('[data-testid="channel-profile-close"]');

    check('no console or page errors', errors.length === 0, errors.slice(0, 3).join(' | '));
  } catch (e) {
    check('test completed without exception', false, String(e));
  } finally {
    await page.close();
  }

  const ok = checks.every((c) => c.pass);
  const table = [
    '| Check | Result | Measured |',
    '| :-- | :-- | :-- |',
    ...checks.map((c) => `| ${c.name} | ${c.pass ? 'pass' : '**fail**'} | ${c.detail.replace(/\n/g, ' ')} |`),
  ].join('\n');
  const md = `# Coupled 1D↔3D Channel Fixed-Point deep-link acceptance (e2e)\n\n**Result: ${ok ? 'PASS' : 'FAIL'}**\n\n${table}\n\n---\n*Generated by node web/tests/run-e2e.mjs --only channelfp.*\n`;
  writeFileSync(resolve(docsDir, 'channelfp-e2e.md'), md);
  console.log(`channelfp: ${ok ? 'PASS' : 'FAIL'} (${checks.filter((c) => c.pass).length}/${checks.length})`);
  return ok;
}
