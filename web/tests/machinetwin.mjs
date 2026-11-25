// Machine Twin workbench deep-link acceptance: Ian opens ?machine-twin=exokey-clamp and SEES the
// machine model + compensation results (compliance map, deflection field, residual, modes, loops).
// The success test for the reusable feature abstracted from the V80/Q17 proofs. No FE solve — the
// machine model is analytical (fieldsmith_solve::machine via WASM).
//
// Run with node tests/run-e2e.mjs --only machinetwin.
import { writeFileSync } from 'node:fs';
import { resolve } from 'node:path';

/** In-page: a checksum of a canvas's opaque RGB pixels (the machine viz paints fillRect, no
 * alpha). Two different field renders give different sums — the pixel-delta idiom for the
 * control cells (getImageData, not the WebGL stash/diffCaps). */
async function canvasSig(page, testid) {
  return page.evaluate((sel) => {
    const c = document.querySelector(`[data-testid="${sel}"]`);
    if (!c) return -1;
    const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
    let sum = 0;
    for (let i = 0; i < d.length; i += 4) sum += d[i] + d[i + 1] + d[i + 2];
    return sum;
  }, testid);
}

/** Drive a NumberInput (commit-on-blur): fill then Enter commits + blurs -> re-solve. */
async function setNum(page, testid, value) {
  await page.fill(`[data-testid="${testid}"]`, String(value));
  await page.press(`[data-testid="${testid}"]`, 'Enter');
}

export async function machinetwinTest(browser, url, { docsDir }) {
  const errors = [];
  const checks = [];
  const check = (name, pass, detail = '') => checks.push({ name, pass: !!pass, detail });
  const page = await browser.newPage({ viewport: { width: 1600, height: 1000 } });
  page.on('console', (m) => { if (m.type() === 'error') errors.push(m.text()); });
  page.on('pageerror', (e) => errors.push(String(e)));

  try {
    // ---- A. THE deep link auto-opens the workbench with the exokey preset ----------------
    await page.goto(`${url}?machine-twin=exokey-clamp`);
    await page.waitForFunction(() => window.fieldsmith, null, { timeout: 120000 });
    await page.waitForSelector('[data-testid="machine-twin-workbench-modal"]', { timeout: 120000 });
    const openViaLink = await page.evaluate(() => !!window.fieldsmith.ui.machineTwinOpen);
    check('deep link ?machine-twin=exokey-clamp auto-opens workbench', openViaLink, `machineTwinOpen=${openViaLink}`);

    // ---- B. the model + results render (Ian's physical-intuition validation) -------------
    await page.waitForSelector('[data-testid="machine-twin-stats"]', { timeout: 120000 });
    const viz = await page.evaluate(() => {
      const q = (s) => document.querySelector(s);
      const stats = q('[data-testid="machine-twin-stats"]')?.textContent || '';
      const compliance = q('[data-testid="machine-twin-compliance-map"]');
      const complianceX = q('[data-testid="machine-twin-compliance-map-x"]');
      const complianceY = q('[data-testid="machine-twin-compliance-map-y"]');
      const defl = q('[data-testid="machine-twin-deflection-field"]');
      const resid = q('[data-testid="machine-twin-residual-map"]');
      // canvas has non-blank pixels?
      const painted = (c) => {
        if (!c) return false;
        const ctx = c.getContext('2d');
        const d = ctx.getImageData(0, 0, c.width, c.height).data;
        let nonzero = 0;
        for (let i = 0; i < d.length; i += 4) if (d[i] || d[i + 1] || d[i + 2]) nonzero++;
        return nonzero > 100;
      };
      return {
        stats,
        compliancePainted: painted(compliance),
        complianceXPainted: painted(complianceX),
        complianceYPainted: painted(complianceY),
        deflPainted: painted(defl),
        residPainted: painted(resid),
        preset: window.fieldsmith.ui.machineTwinPreset,
      };
    });
    check('preset is exokey-clamp', viz.preset === 'exokey-clamp', viz.preset);
    check('compliance color map painted', viz.compliancePainted, 'canvas non-blank');
    check('X compliance map painted (directional)', viz.complianceXPainted, 'canvas non-blank');
    check('Y compliance map painted (directional)', viz.complianceYPainted, 'canvas non-blank');
    check('deflection field painted', viz.deflPainted, 'canvas non-blank');
    check('residual map painted', viz.residPainted, 'canvas non-blank');
    check('stats show uncompensated + compensated', /Uncompensated/.test(viz.stats) && /Compensated/.test(viz.stats), viz.stats.slice(0, 80));
    const reduction = await page.evaluate(() => {
      const t = document.querySelector('[data-testid="machine-twin-stats"]')?.textContent || '';
      const m = t.match(/(\d+)% reduction/);
      return m ? parseInt(m[1], 10) : 0;
    });
    check('compensation reduces error (>50%)', reduction > 50, `${reduction}% reduction`);

    // ---- C. modes + three loops render --------------------------------------------------
    const modesLoops = await page.evaluate(() => {
      const t = document.querySelector('[data-testid="machine-twin-workbench-modal"]')?.textContent || '';
      return { modes: /Hz/.test(t), loops: /Pre-compensation/.test(t) && /Thermal/.test(t) && /Capacitance/.test(t) };
    });
    check('estimated modes table renders', modesLoops.modes, 'Hz present');
    check('three nested loops status renders', modesLoops.loops, 'precomp/thermal/capacitance');

    // ---- D. Escape closes; HUD button re-opens ------------------------------------------
    await page.keyboard.press('Escape');
    await page.waitForFunction(() => !window.fieldsmith.ui.machineTwinOpen, null, { timeout: 10000 });
    check('Escape closes workbench', true, 'closed');
    await page.click('[data-testid="hud-open-machine-twin"]');
    await page.waitForSelector('[data-testid="machine-twin-workbench-modal"]', { timeout: 30000 });
    check('HUD button re-opens workbench', await page.evaluate(() => !!window.fieldsmith.ui.machineTwinOpen), 'reopened');
    // The re-open re-runs the preset effect (async toolpath load) — wait for results to settle.
    await page.waitForSelector('[data-testid="machine-twin-stats"]', { timeout: 120000 });

    // ---- E. full machine-spec editor is present + editable; an edit redraws the viz -----
    const editorPresent = await page.evaluate(() => {
      const q = (s) => !!document.querySelector(s);
      return {
        envX: q('[data-testid="mt-env-x"]'),
        toolD: q('[data-testid="mt-tool-d"]'),
        toolL: q('[data-testid="mt-tool-l"]'),
        kc: q('[data-testid="mt-kc"]'),
        modelErr: q('[data-testid="mt-model-error"]'),
        xbridgeToggle: q('[data-testid="mt-xbridge-toggle"]'),
      };
    });
    check('machine-spec editor controls render (envelope/tool/cutting/model)',
      editorPresent.envX && editorPresent.toolD && editorPresent.toolL && editorPresent.kc && editorPresent.modelErr,
      JSON.stringify(editorPresent));
    await page.click('[data-testid="mt-xbridge-toggle"]');
    const beamExpanded = await page.evaluate(() => !!document.querySelector('[data-testid="mt-xbridge-len"]'));
    check('X-bridge beam card expands to section/dimension fields', beamExpanded, 'mt-xbridge-len visible');
    // Pixel-delta: lengthening the tool stickout (10 -> 40 mm) raises tool deflection (~L^3),
    // so the deflection field must repaint with a different pixel signature.
    const deflBefore = await canvasSig(page, 'machine-twin-deflection-field');
    await setNum(page, 'mt-tool-l', 40);
    await page.waitForFunction((b) => {
      const c = document.querySelector('[data-testid="machine-twin-deflection-field"]');
      if (!c) return false;
      const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
      let s = 0; for (let i = 0; i < d.length; i += 4) s += d[i] + d[i + 1] + d[i + 2];
      return s !== b;
    }, deflBefore, { timeout: 30000 });
    const deflAfter = await canvasSig(page, 'machine-twin-deflection-field');
    check('tool stickout edit redraws deflection field (pixel-delta)', deflAfter !== deflBefore && deflAfter > 0, `${deflBefore} -> ${deflAfter}`);
    await setNum(page, 'mt-tool-l', 10); // restore

    // ---- F. thermal loop: enabling thermistors activates drift + the thermal readout -----
    await page.click('[data-testid="mt-thermal-enable"]');
    await page.waitForFunction(() => /peak/.test(document.querySelector('[data-testid="machine-twin-stats"]')?.textContent || ''), null, { timeout: 30000 });
    const thermalOn = await page.evaluate(() => {
      const stats = document.querySelector('[data-testid="machine-twin-stats"]')?.textContent || '';
      const modal = document.querySelector('[data-testid="machine-twin-workbench-modal"]')?.textContent || '';
      return { peak: /peak\s+[\d.]+\s+µm/.test(stats), active: /Thermal:\s*active/.test(modal) };
    });
    check('thermal enable surfaces peak-drift readout', thermalOn.peak, 'thermal peak µm shown');
    check('thermal loop status flips to active', thermalOn.active, 'loops.thermal active');

    // ---- G. extreme bound: a perfect model (0% calibration error) fully compensates ------
    await setNum(page, 'mt-model-error', 0);
    await page.waitForFunction(() => {
      const m = (document.querySelector('[data-testid="machine-twin-stats"]')?.textContent || '').match(/(\d+)% reduction/);
      return m && parseInt(m[1], 10) >= 99;
    }, null, { timeout: 30000 });
    const perfectReduction = await page.evaluate(() => {
      const m = (document.querySelector('[data-testid="machine-twin-stats"]')?.textContent || '').match(/(\d+)% reduction/);
      return m ? parseInt(m[1], 10) : 0;
    });
    check('perfect model (0% error) compensates ~fully (>=99%)', perfectReduction >= 99, `${perfectReduction}% reduction`);
    await setNum(page, 'mt-model-error', 15); // restore

    // ---- H. toolpath import: a user G-code file replaces the preset and re-solves --------
    const importedGcode = 'G21\nG90\nG0 X100 Y100 Z5 F2200\nG1 Z-1 F110\nG1 X200 Y100 Z-1 F420\nG1 X200 Y200 Z-1 F420\nG1 X100 Y100 Z-1 F420\n';
    await page.setInputFiles('[data-testid="machine-twin-file-input"]', {
      name: 'import-test.nc', mimeType: 'text/plain', buffer: Buffer.from(importedGcode),
    });
    // Wait for the re-solve to land (the name updates a commit before the post-paint solve
    // effect recomputes the stats), so poll the cutting-point count, not just the name.
    await page.waitForFunction(() => {
      const t = document.querySelector('[data-testid="machine-twin-workbench-modal"]')?.textContent || '';
      const m = t.match(/(\d+) cutting pts/);
      return /import-test\.nc/.test(t) && m && parseInt(m[1], 10) < 100;
    }, null, { timeout: 30000 });
    const imported = await page.evaluate(() => {
      const modal = document.querySelector('[data-testid="machine-twin-workbench-modal"]')?.textContent || '';
      const m = modal.match(/(\d+) cutting pts/);
      return { name: /import-test\.nc/.test(modal), n: m ? parseInt(m[1], 10) : -1 };
    });
    check('imported toolpath replaces preset (name shown)', imported.name, 'import-test.nc');
    check('imported toolpath re-solves (small cutting-point count)', imported.n > 0 && imported.n < 100, `${imported.n} cutting pts`);

    // ---- I. mobile (<=900 px): the workbench renders + paints without crashing -----------
    const mobileErrors = [];
    const mpage = await browser.newPage({ viewport: { width: 390, height: 844 } });
    mpage.on('pageerror', (e) => mobileErrors.push(String(e)));
    try {
      await mpage.goto(`${url}?machine-twin=exokey-clamp`);
      await mpage.waitForFunction(() => window.fieldsmith, null, { timeout: 120000 });
      await mpage.waitForSelector('[data-testid="machine-twin-stats"]', { timeout: 120000 });
      const mPainted = await mpage.evaluate(() => {
        const c = document.querySelector('[data-testid="machine-twin-compliance-map"]');
        if (!c) return false;
        const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
        let n = 0; for (let i = 0; i < d.length; i += 4) if (d[i] || d[i + 1] || d[i + 2]) n++;
        return n > 100;
      });
      check('mobile 390px workbench renders + compliance map paints', mPainted, 'canvas non-blank');
      check('mobile no page errors', mobileErrors.length === 0, mobileErrors.slice(0, 2).join(' | '));
    } catch (e) {
      check('mobile workbench completed without exception', false, String(e));
    } finally {
      await mpage.close();
    }

    // ---- J. no spurious persistent error surface during a healthy solve ------------------
    const errorSurfaceAbsent = await page.evaluate(() => !document.querySelector('[data-testid="machine-twin-error"]'));
    check('no spurious error surface on healthy solve (role=alert wired)', errorSurfaceAbsent, 'machine-twin-error absent');

    // ---- K. 2026-11-25 empirical chatter anchor deep link (?machine-twin=duet-6061-surfacing) ---
    await page.goto(`${url}?machine-twin=duet-6061-surfacing`);
    await page.waitForFunction(() => window.fieldsmith, null, { timeout: 120000 });
    await page.waitForSelector('[data-testid="machine-twin-engagement-card"]', { timeout: 120000 });
    const surf6061 = await page.evaluate(() => {
      const q = (s) => document.querySelector(s);
      const c = q('[data-testid="machine-twin-chatter-map"]');
      let painted = false;
      let redHazardPx = 0;
      if (c) {
        const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
        let nz = 0;
        for (let i = 0; i < d.length; i += 4) {
          if (d[i] || d[i + 1] || d[i + 2]) nz++;
          if (d[i] > 200 && d[i + 1] < 100 && d[i + 2] < 100) redHazardPx++;
        }
        painted = nz > 100 && redHazardPx > 0;
      }
      return {
        preset: window.fieldsmith.ui.machineTwinPreset,
        envX: q('[data-testid="mt-env-x"]')?.value,
        envY: q('[data-testid="mt-env-y"]')?.value,
        toolD: q('[data-testid="mt-tool-d"]')?.value,
        flutes: q('[data-testid="mt-tool-flutes"]')?.value,
        chatterPainted: painted,
        redHazardPx,
        chatterBadge: q('[data-testid="machine-twin-chatter-badge"]')?.textContent || '',
        finishBadge: q('[data-testid="machine-twin-finish-badge"]')?.textContent || '',
        cardText: q('[data-testid="machine-twin-engagement-card"]')?.textContent || '',
      };
    });
    check('deep link ?machine-twin=duet-6061-surfacing loads 300x320 / ⌀8x3F preset',
      surf6061.preset === 'duet-6061-surfacing' && surf6061.envX === '300' && surf6061.envY === '320' && surf6061.toolD === '8' && surf6061.flutes === '3',
      `preset=${surf6061.preset} env=${surf6061.envX}x${surf6061.envY} D=${surf6061.toolD} flutes=${surf6061.flutes}`);
    check('engagement & chatter canvas painted with Row 1 red hazard segment', surf6061.chatterPainted, `redHazardPx=${surf6061.redHazardPx}`);
    check('Row 1 buried slot+ramp flagged as CHATTER HAZARD while open rows stay 0 hazard',
      /CHATTER HAZARD/.test(surf6061.chatterBadge) && /open hazard moves:\s*0/.test(surf6061.cardText) && /100%-WOC slot\+ramp moves:\s*1/.test(surf6061.cardText),
      surf6061.chatterBadge);
    check('zig-zag +X conventional rows flag ZIG-ZAG NOD BANDING',
      /ZIG-ZAG NOD BANDING/.test(surf6061.finishBadge),
      surf6061.finishBadge);

    // Switching preset to duet-6061-finish (0.05 mm unidirectional -X climb) clears both hazards:
    await page.selectOption('[data-testid="machine-twin-preset-select"]', 'duet-6061-finish');
    await page.waitForFunction(() => {
      const cb = document.querySelector('[data-testid="machine-twin-chatter-badge"]')?.textContent || '';
      const fb = document.querySelector('[data-testid="machine-twin-finish-badge"]')?.textContent || '';
      return /STABLE/.test(cb) && /UNIDIRECTIONAL CLIMB/.test(fb);
    }, null, { timeout: 30000 });
    const fin6061 = await page.evaluate(() => ({
      chatterBadge: document.querySelector('[data-testid="machine-twin-chatter-badge"]')?.textContent || '',
      finishBadge: document.querySelector('[data-testid="machine-twin-finish-badge"]')?.textContent || '',
    }));
    check('duet-6061-finish preset clears chatter + switches to UNIDIRECTIONAL CLIMB (100% / 0%)',
      /STABLE/.test(fin6061.chatterBadge) && /UNIDIRECTIONAL CLIMB/.test(fin6061.finishBadge) && /0%\s*conv/.test(fin6061.finishBadge),
      `${fin6061.chatterBadge} | ${fin6061.finishBadge}`);

    check('no console/page errors', errors.length === 0, errors.slice(0, 3).join(' | '));
  } catch (e) {
    check('test completed without exception', false, String(e));
  } finally {
    await page.close();
  }

  const ok = checks.every((c) => c.pass);
  const table = ['| Check | Result | Measured |', '| :-- | :-- | :-- |',
    ...checks.map((c) => `| ${c.name} | ${c.pass ? 'pass' : '**fail**'} | ${c.detail.replace(/\n/g, ' ')} |`)].join('\n');
  const md = `# Machine Twin workbench deep-link acceptance (e2e)\n\n**Result: ${ok ? 'PASS' : 'FAIL'}**\n\n${table}\n\n---\n*Generated by node tests/run-e2e.mjs --only machinetwin.*\n`;
  writeFileSync(resolve(docsDir, 'machinetwin-e2e.md'), md);
  console.log(`machinetwin: ${ok ? 'PASS' : 'FAIL'} (${checks.filter((c) => c.pass).length}/${checks.length})`);
  return ok;
}