// ExoKey §4.2 dogbone clamp material & brinelling trade deep-link acceptance (V77 / V78 -> T29):
// Opens ?example=exokey-clamp and verifies the 3D P2 multi-material clamp solve, WebGL framebuffer
// render, Hertzian socket-rim brinelling summary, live @assert contracts, and 1-click material
// trade switching (G10/FR4 -> Al 6061-T6 BRINELLS -> Al 7075-T6 ELASTIC).
//
// Run with node tests/run-e2e.mjs --only exokeyclamp.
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
    }));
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

export async function exokeyclampTest(browser, url, { docsDir }) {
  const errors = [];
  const checks = [];
  const check = (name, pass, detail = '') => checks.push({ name, pass: !!pass, detail });
  const page = await browser.newPage({ viewport: { width: 1600, height: 1000 } });
  page.on('console', (m) => {
    if (m.type() === 'error') errors.push(m.text());
  });
  page.on('pageerror', (e) => errors.push(String(e)));

  try {
    // 1. Deep link ?example=exokey-clamp auto-opens T29 in Results and solves the 3D clamp
    await page.goto(`${url}?example=exokey-clamp`);
    await page.waitForFunction(() => window.fieldsmith, null, { timeout: 120000 });
    const initInfo = await page.evaluate(() => ({
      name: window.fieldsmith.store.doc.name,
      lens: window.fieldsmith.store.lens,
      mat: window.fieldsmith.store.doc.material,
      sheetId: window.fieldsmith.ui.tutorialSheetId,
      lets: (window.fieldsmith.store.doc.lets || []).map((l) => l.name),
    }));
    check(
      'deep link ?example=exokey-clamp loads T29 in results lens',
      initInfo.sheetId === 'T29' && initInfo.lens === 'results' && initInfo.mat === 'g10_fr4',
      JSON.stringify(initInfo),
    );
    check(
      'T29 exposes parametric let bindings (plate_t, ball_pitch, sock_dia, m3_preload)',
      ['plate_t', 'ball_pitch', 'sock_dia', 'm3_preload'].every((k) => initInfo.lets.includes(k)),
      initInfo.lets.join(', '),
    );

    await awaitAnalysisReady(page, 'G10 baseline');
    await page.waitForSelector('[data-testid="results-material-hertz-card"]', { timeout: 30000 });
    await page.waitForSelector('[data-testid="results-live-asserts"]', { timeout: 30000 });

    // 2. WebGL viewport renders non-blank pixels on the solved 3D clamp mesh
    const glNonBlank = await page.evaluate(() => {
      const vp = window.fieldsmith.viewport;
      if (!vp) return -1;
      vp.render();
      const gl = vp.renderer.domElement.getContext('webgl2');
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
    check('3D clamp WebGL viewport renders non-blank solved mesh', glNonBlank > 200, `diffSamples=${glNonBlank}`);

    // 3. G10 baseline: 5/5 @assert contracts PASS, socket_rim ELASTIC, p0 ~ 145.5 MPa
    const g10Data = await page.evaluate(() => {
      const lvl = window.fieldsmith.analysis.latest;
      const c = lvl.meta.cases[0];
      const plate = (c.material_summaries || []).find((m) => m.is_primary);
      const hr = (c.hertz_reports || [])[0];
      const verdict = document.querySelector('[data-testid="hertz-verdict-socket_rim"]')?.textContent?.trim() || '';
      const assertText = document.querySelector('[data-testid="results-live-asserts"]')?.textContent || '';
      return { plate, hr, verdict, assertText };
    });
    check(
      'G10 baseline Hertz p0 matches V78 (~145.5 MPa) & stays ELASTIC',
      g10Data.verdict === 'ELASTIC' && Math.abs((g10Data.hr?.p0_mpa ?? 0) - 145.4656) < 0.2,
      `p0=${g10Data.hr?.p0_mpa?.toFixed(2)} MPa, verdict=${g10Data.verdict}`,
    );
    check(
      'G10 baseline passes 5 / 5 live @assert contracts',
      /5\s*\/\s*5\s*PASS/.test(g10Data.assertText),
      g10Data.assertText.slice(0, 90),
    );

    // 4. 1-click swap to Al 6061-T6: bowing drops, socket_rim flips to BRINELLS (0.87x < 1.0)
    await page.click('[data-testid="trade-mat-al6061_t6"]');
    await awaitAnalysisReady(page, 'Al 6061-T6 swap');
    const al6Data = await page.evaluate(() => {
      const lvl = window.fieldsmith.analysis.latest;
      const c = lvl.meta.cases[0];
      const plate = (c.material_summaries || []).find((m) => m.is_primary);
      const hr = (c.hertz_reports || [])[0];
      const verdict = document.querySelector('[data-testid="hertz-verdict-socket_rim"]')?.textContent?.trim() || '';
      const assertText = document.querySelector('[data-testid="results-live-asserts"]')?.textContent || '';
      return { plate, hr, verdict, assertText };
    });
    check(
      'Al 6061-T6 swap reduces clamp bowing vs G10 (series-coupled stiffness gain)',
      (al6Data.plate?.max_uz ?? 1) < (g10Data.plate?.max_uz ?? 0),
      `G10 ${g10Data.plate?.max_uz?.toFixed(4)} mm -> 6061 ${al6Data.plate?.max_uz?.toFixed(4)} mm`,
    );
    check(
      'Al 6061-T6 wedged Hertz p0 (~316 MPa) > 276 MPa yield -> BRINELLS',
      al6Data.verdict === 'BRINELLS' && (al6Data.hr?.yield_sf ?? 9) < 1.0 && /2\s*\/\s*5\s*PASS/.test(al6Data.assertText),
      `p0_wedge=${al6Data.hr?.p0_wedge_mpa?.toFixed(1)} MPa, yield_sf=${al6Data.hr?.yield_sf?.toFixed(2)}, verdict=${al6Data.verdict}`,
    );

    // 5. 1-click swap to Al 7075-T6: socket_rim returns to ELASTIC (yield_sf ~ 1.57x, anti-brinelling passes -> 3/5)
    await page.click('[data-testid="trade-mat-al7075_t6"]');
    await awaitAnalysisReady(page, 'Al 7075-T6 swap');
    const al7Data = await page.evaluate(() => {
      const lvl = window.fieldsmith.analysis.latest;
      const hr = (lvl.meta.cases[0].hertz_reports || [])[0];
      const verdict = document.querySelector('[data-testid="hertz-verdict-socket_rim"]')?.textContent?.trim() || '';
      const assertText = document.querySelector('[data-testid="results-live-asserts"]')?.textContent || '';
      return { hr, verdict, assertText };
    });
    check(
      'Al 7075-T6 wedged Hertz p0 (~320 MPa) < 503 MPa yield -> ELASTIC',
      al7Data.verdict === 'ELASTIC' && (al7Data.hr?.yield_sf ?? 0) > 1.5 && /3\s*\/\s*5\s*PASS/.test(al7Data.assertText),
      `p0_wedge=${al7Data.hr?.p0_wedge_mpa?.toFixed(1)} MPa, yield_sf=${al7Data.hr?.yield_sf?.toFixed(2)}, verdict=${al7Data.verdict}`,
    );

    // 6. Query-param overrides (?example=T29&material=al6061_t6&lens=setup) honor sheet, material & lens
    await page.goto(`${url}?example=T29&material=al6061_t6&lens=setup`);
    await page.waitForFunction(() => window.fieldsmith, null, { timeout: 120000 });
    const qpInfo = await page.evaluate(() => ({
      sheetId: window.fieldsmith.ui.tutorialSheetId,
      mat: window.fieldsmith.store.doc.material,
      lens: window.fieldsmith.store.lens,
      hasPresets: !!document.querySelector('[data-testid="doc-material-presets"]'),
      hasPitchLet: !!document.querySelector('[data-testid="let-input-ball_pitch"]'),
    }));
    check(
      'query params ?example=T29&material=al6061_t6&lens=setup set sheet, material & setup lens',
      qpInfo.sheetId === 'T29' && qpInfo.mat === 'al6061_t6' && qpInfo.lens === 'setup' && qpInfo.hasPresets && qpInfo.hasPitchLet,
      JSON.stringify(qpInfo),
    );

    check('no console/page errors', errors.length === 0, errors.slice(0, 3).join(' | '));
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
  const md = `# ExoKey §4.2 dogbone clamp material & brinelling trade deep-link acceptance (e2e)\n\n**Result: ${ok ? 'PASS' : 'FAIL'}**\n\n${table}\n\n---\n*Generated by node tests/run-e2e.mjs --only exokeyclamp.*\n`;
  writeFileSync(resolve(docsDir, 'exokeyclamp-e2e.md'), md);
  console.log(`exokeyclamp: ${ok ? 'PASS' : 'FAIL'} (${checks.filter((c) => c.pass).length}/${checks.length})`);
  return ok;
}
