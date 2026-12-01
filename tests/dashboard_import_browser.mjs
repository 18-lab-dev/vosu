import fs from 'node:fs';
import path from 'node:path';

export async function runImportChecks({ browser, watchBrowser, diagnostics, failures, check, report, DASHBOARD, importFixtures }) {
  const context = await browser.newContext({ viewport: { width: 1280, height: 900 } });
  watchBrowser(context, diagnostics);
  const page = await context.newPage();
  page.on('pageerror', (error) => failures.push(`import: page error ${error.message}`));
  const archive = (name) => path.join(importFixtures, `${name}.zip`);
  const zipButton = () => page.getByRole('button', { name: 'Import .zip', exact: true });
  const status = page.locator('#toast .toast__message');
  const waitForStatus = (prefix) => status.filter({ hasText: prefix }).waitFor({ timeout: 8000 });

  async function pick(name) {
    const button = zipButton();
    await button.waitFor({ timeout: 8000 });
    const [chooser] = await Promise.all([
      page.waitForEvent('filechooser', { timeout: 8000 }),
      button.click({ timeout: 8000 }),
    ]);
    await chooser.setFiles(archive(name));
  }

  async function drop(name) {
    const data = await page.evaluateHandle(({ name, bytes }) => {
      const transfer = new DataTransfer();
      transfer.items.add(new File([Uint8Array.from(bytes)], name, { type: 'application/zip' }));
      return transfer;
    }, { name: `${name}.zip`, bytes: Array.from(fs.readFileSync(archive(name))) });
    try {
      const main = page.locator('#main-content');
      await main.dispatchEvent('dragover', { dataTransfer: data });
      await main.dispatchEvent('drop', { dataTransfer: data });
    } finally {
      await data.dispose();
    }
  }

  try {
    await page.goto(DASHBOARD + '/', { waitUntil: 'domcontentloaded' });
    await pick('broken');
    await waitForStatus('manifest.toml (line 1, col');
    await drop('overlay');
    await waitForStatus('Imported overlay.');
    const card = page.locator('.counter-card').filter({ has: page.locator('[data-copy-value$="/overlay/"]') });
    await card.waitFor({ timeout: 8000 });
    check(await card.count() === 1, 'import: overlay ZIP is visible in the current list');

    await pick('overlay');
    const confirm = page.getByRole('dialog', { name: 'Replace local package?' });
    await confirm.waitFor({ timeout: 8000 });
    const replaced = page.waitForResponse((r) => r.url().includes('/api/counters/import?') && new URL(r.url()).searchParams.get('replace') === 'true');
    await confirm.getByRole('button', { name: 'Replace', exact: true }).click();
    check((await replaced).ok(), 'import: replacement confirmed as a separate acknowledged upload');
    await waitForStatus('Imported overlay.');

    await page.goto(DASHBOARD + '/tools', { waitUntil: 'domcontentloaded' });
    await zipButton().waitFor({ timeout: 8000 });
    await drop('tool');
    await waitForStatus('Imported import-browser-tool.');
    await page.getByText('Imported browser tool', { exact: true }).first().waitFor({ timeout: 8000 });

    await page.goto(DASHBOARD + '/plugins', { waitUntil: 'domcontentloaded' });
    await zipButton().waitFor({ timeout: 8000 });
    await drop('plugin');
    await waitForStatus('Imported test.import.browser.');
    const plugin = page.locator('.plugin-list > li').filter({ hasText: 'Imported browser plugin' });
    await plugin.waitFor({ timeout: 8000 });
    await plugin.getByRole('button', { name: 'Review and approve Imported browser plugin' }).click();
    const review = page.getByRole('dialog', { name: 'Approve Imported browser plugin?' });
    await review.waitFor({ timeout: 8000 });
    check((await review.textContent()).includes('Approve only code you trust.'), 'import: native plugin requires explicit approval and shows the usual warning');
    await review.getByRole('button', { name: 'Cancel approval for Imported browser plugin', exact: true }).click();
    report.packageImport = { fileChooser: true, drop: ['overlay', 'tool', 'plugin'], replace: true, requiresApproval: true };
  } finally {
    await context.close();
  }
}
