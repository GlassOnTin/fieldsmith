// Machine Twin workbench deep-link acceptance: Ian opens ?machine-twin=exokey-clamp and SEES the
// machine model + compensation results (compliance map, deflection field, residual, modes, loops).
// The success test for the reusable feature abstracted from the V80/Q17 proofs. No FE solve — the
// machine model is analytical (fieldsmith_solve::machine via WASM).
//
// Run with node tests/run-e2e.mjs --only machinetwin.
import { writeFileSync } from 'node:fs';
import { resolve } from 'node:path';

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
        deflPainted: painted(defl),
        residPainted: painted(resid),
        preset: window.fieldsmith.ui.machineTwinPreset,
      };
    });
    check('preset is exokey-clamp', viz.preset === 'exokey-clamp', viz.preset);
    check('compliance color map painted', viz.compliancePainted, 'canvas non-blank');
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