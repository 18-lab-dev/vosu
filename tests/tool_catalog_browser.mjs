// Required headless companion to tool_catalog_smoke.py (isolated daemon on
// 25151, test-harness catalog listener). Drives catalog v2 management in
// Chromium through the dashboard itself and saves screenshots of each state.
import { mkdir } from 'node:fs/promises';
import {browserReceipt, watchBrowser} from './browser_diagnostics.mjs';

const [modulePath, evidence, first, second, username, password, pluginSecret] = process.argv.slice(2);
if (!modulePath || !evidence || !first || !second || !username || !password || !pluginSecret) {
  throw new Error('Usage: node tool_catalog_browser.mjs <playwright index.mjs> <evidence> <first source> <second source> <username> <password> <plugin secret>');
}
const DASHBOARD = 'http://127.0.0.1:25151';
const WARNING = 'Plugins from this source can run in-process, with the same memory access as vosu itself. Only trust sources you control or know well.';
const {pathToFileURL} = await import('node:url');
const { chromium } = await import(pathToFileURL(modulePath).href);
await mkdir(evidence, { recursive: true });
const browser = await chromium.launch({ headless: true, executablePath: process.env.VOSU_CHROMIUM || undefined });
const check = (condition, message) => { if (!condition) throw new Error(message); };
const diagnostics = [];
const cases = [];
const passed = (name) => { cases.push(name); console.log(name); };
const sources = (page) => page.evaluate(() => fetch('/api/catalog/sources').then((r) => r.json()));
const record = async (page, source) => (await sources(page)).sources.find((entry) => entry.source === source);

async function changeSource(page, source, operation, field, expected, click) {
  // Observe the production write, not a GET issued while its transaction
  // still holds the source store. The write returns the committed view.
  const endpoint = `${DASHBOARD}/api/catalog/sources/${encodeURIComponent(source)}/${operation}`;
  const [response] = await Promise.all([
    page.waitForResponse((r) => r.url() === endpoint && r.request().method() === 'POST'),
    click(),
  ]);
  check(response.status() === 200, `${operation}: expected HTTP 200, got ${response.status()}`);
  const saved = (await response.json()).sources?.find((entry) => entry.source === source);
  check(saved?.[field] === expected, `${operation}: expected ${field}=${expected} in the committed view`);
}

async function themed(theme) {
  const context = await browser.newContext({
    viewport: { width: 1440, height: 1100 }, colorScheme: theme,
    storageState: { cookies: [], origins: [{ origin: DASHBOARD, localStorage: [{ name: 'vosu.theme.v1', value: theme }] }] },
  });
  watchBrowser(context, diagnostics);
  const page = await context.newPage();
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  return { context, page, errors };
}

async function trustToggle(page, source) {
  await page.goto(`${DASHBOARD}/settings`);
  const row = page.locator(`#catalog-sources .catalog-source-row[data-source="${source}"]`);
  await row.waitFor({ timeout: 15000 });
  return { row, toggle: row.getByRole('switch', { name: `Trust ${source}`, exact: true }) };
}

async function grantWarning(page, toggle, shot) {
  await toggle.click();
  const dialog = page.getByRole('dialog', { name: 'Trust this catalog source?' });
  await dialog.waitFor();
  check(await dialog.locator('.catalog-warning').textContent() === WARNING, 'trust warning text is not the exact normative text');
  if (shot) await dialog.screenshot({ path: `${evidence}/${shot}.png` });
  return dialog;
}

async function planDialog(page, install, shot) {
  await install.click();
  const dialog = page.locator('dialog.catalog-plan[open]');
  await dialog.waitFor({ timeout: 15000 });
  if (shot) await dialog.screenshot({ path: `${evidence}/${shot}.png` });
  return dialog;
}

async function confirmPlan(page, dialog, expected, shot) {
  await dialog.getByRole('button', { name: /^Install/ }).click();
  const outcome = dialog.locator('.catalog-outcome, .catalog-failures:not(.catalog-plan__errors)');
  await outcome.first().waitFor({ timeout: 45000 });
  const text = await outcome.first().textContent();
  check(text.includes(expected), `outcome lacks "${expected}": ${text}`);
  if (shot) await dialog.screenshot({ path: `${evidence}/${shot}.png` });
  await dialog.getByRole('button', { name: 'Close', exact: true }).click();
}

try {
  const { context, page, errors } = await themed('dark');

  // 1. Trust: the exact warning before EVERY false→true grant.
  let { row, toggle } = await trustToggle(page, first);
  let dialog = await grantWarning(page, toggle, 'trust-warning');
  await dialog.getByRole('button', { name: 'Cancel', exact: true }).click();
  check(!(await record(page, first)).trusted && !await toggle.isChecked(), 'cancelled warning granted trust');
  dialog = await grantWarning(page, toggle);
  await changeSource(page, first, 'trust', 'trusted', true,
    () => dialog.getByRole('button', { name: 'Trust source', exact: true }).click());
  await changeSource(page, first, 'trust', 'trusted', false, () => toggle.click()); // no warning
  check(await page.getByRole('dialog', { name: 'Trust this catalog source?' }).count() === 0, 'untrust showed the grant warning');
  dialog = await grantWarning(page, toggle); // shown again: nothing remembered
  await dialog.getByRole('button', { name: 'Cancel', exact: true }).click();
  passed('trust: exact warning before each grant, cancel keeps untrusted, no remembered bypass');

  // 2. Write-only credential and the private-network flag.
  await row.getByRole('button', { name: `Credential for ${first}`, exact: true }).click();
  dialog = page.getByRole('dialog', { name: `Credential for ${first}` });
  await dialog.waitFor();
  await dialog.screenshot({ path: `${evidence}/credential-dialog.png` });
  await dialog.getByLabel('Username').fill(username);
  await dialog.getByLabel('Password').fill(password);
  await dialog.getByRole('button', { name: 'Save credential' }).click();
  await row.getByText('Credential saved', { exact: true }).waitFor();
  const html = await page.content();
  const storage = await page.evaluate(() => JSON.stringify([{ ...localStorage }, { ...sessionStorage }]));
  for (const secret of [username, password]) {
    check(!html.includes(secret) && !storage.includes(secret), 'credential readable in the page or browser storage');
  }
  check((await record(page, first)).has_credential, 'credential not saved');
  const privateNetwork = row.getByRole('switch', { name: `Allow private network for ${first}`, exact: true });
  await changeSource(page, first, 'private-network', 'private_network', true, () => privateNetwork.click());
  await page.locator('#catalog-sources').screenshot({ path: `${evidence}/sources-dark.png` });
  await changeSource(page, first, 'private-network', 'private_network', false, () => privateNetwork.click());
  await row.getByRole('button', { name: `Credential for ${first}`, exact: true }).click();
  await page.getByRole('dialog', { name: `Credential for ${first}` }).getByRole('button', { name: 'Delete credential' }).click();
  await row.getByText('No credential', { exact: true }).waitFor();
  passed('credential: write-only save/delete, never in DOM or storage; private toggle round-trips');

  // 3. Both reviews disclose the Linux opt-in before any confirmation.
  await page.goto(`${DASHBOARD}/plugins`);
  const namespaceNotice = 'On Linux, this plugin can create user namespaces, which Chromium-style sandboxes need.';
  await page.getByRole('button', { name: 'Review and approve M7 official fixture' }).click();
  const approval = page.getByRole('dialog', { name: 'Approve M7 official fixture?' });
  await approval.getByText(namespaceNotice, { exact: true }).waitFor();
  await approval.getByRole('button', { name: /^Cancel/ }).click();
  const paths = page.locator('.tools-catalog [data-catalog-entry="acme.paths"]');
  dialog = await planDialog(page, paths.getByRole('button', { name: `Install acme.paths from ${first}` }), null);
  const review = await dialog.textContent();
  await dialog.getByText(namespaceNotice, { exact: true }).waitFor();
  for (const fact of ['Native code', 'Runs as a separate process', 'Untrusted source', 'install paths', 'Approve running acme.paths']) {
    check(review.includes(fact), `plan review lacks "${fact}"`);
  }
  const install = dialog.getByRole('button', { name: /^Install/ });
  check(await install.isDisabled(), 'unapproved native plan can be confirmed');
  await dialog.screenshot({ path: `${evidence}/plan-review-d8.png` });
  await dialog.getByRole('checkbox').check();
  await confirmPlan(page, dialog, 'Loaded', 'plan-outcome-process');

  // 4. Untrusted in-process: an error plan that cannot be confirmed.
  const echo = page.locator('.tools-catalog [data-catalog-entry="acme.echo"]');
  dialog = await planDialog(page, echo.getByRole('button', { name: `Install acme.echo from ${first}` }), 'plan-error');
  check(await dialog.locator('.catalog-plan__errors').count() === 1, 'in-process plugin from an untrusted source was not an error plan');
  check(await dialog.getByRole('button', { name: /^Install/ }).isDisabled(), 'error plan can be confirmed');
  await dialog.getByRole('button', { name: 'Close', exact: true }).click();

  // 5. Trust the source (warning again), then the in-process plugin loads.
  ({ row, toggle } = await trustToggle(page, first));
  dialog = await grantWarning(page, toggle);
  await changeSource(page, first, 'trust', 'trusted', true,
    () => dialog.getByRole('button', { name: 'Trust source', exact: true }).click());
  await page.goto(`${DASHBOARD}/plugins`);
  dialog = await planDialog(page, echo.getByRole('button', { name: `Install acme.echo from ${first}` }), null);
  check((await dialog.textContent()).includes('Trusted source'), 'trusted plan not labelled');
  await confirmPlan(page, dialog, 'Loaded', 'plan-outcome-loaded');

  // 5b. D1: plugins and web tools live on separate tabs; plugin settings
  // come from the validated schema and a password is never shown again,
  // not even after a failed save.
  const plugins = page.locator('section.plugins');
  const echoRow = plugins.locator('[data-catalog-plugin="acme.echo"]');
  await echoRow.waitFor({ timeout: 15000 });
  // Runtime and source trust stay visible on the row itself, not only in Details.
  const echoFacts = echoRow.locator('.plugin-row__facts');
  check(await echoFacts.isVisible() && await echoFacts.textContent() === 'Inside vosu · Trusted source',
    `acme.echo row lacks its runtime and source trust: ${await echoRow.textContent()}`);
  check((await echoRow.locator('.tool-status').textContent()).includes('Running'), `acme.echo row is not Running: ${await echoRow.textContent()}`);
  check(await plugins.locator('[data-catalog-plugin="acme.paths"]').count() === 1, 'the catalog process plugin is not listed under Plugins');
  await plugins.locator('[data-catalog-plugin="acme.paths"][data-state="running"]').waitFor();
  check(await plugins.locator('[data-tool-id]').count() === 0, 'a web tool is listed under Plugins');
  check(await page.locator('.tools-catalog [data-catalog-entry="catalog-tool"]').count() === 0, 'a catalog web tool is listed on /plugins');
  await echoRow.getByRole('button', { name: 'Settings for acme.echo', exact: true }).click();
  const settings = page.locator('#dashboard-dialog');
  const token = settings.getByLabel('API token', { exact: true });
  await token.waitFor({ timeout: 15000 });
  check(await settings.getByLabel('Label', { exact: true }).inputValue() === 'hello', 'schema default not applied');
  await settings.getByLabel('Label', { exact: true }).fill('from the dashboard');
  await token.fill(pluginSecret);
  // One failed save (the network refuses it): the typed secret is cleared.
  await page.route('**/api/plugins/acme.echo/settings', (route) => (route.request().method() === 'POST'
    ? route.fulfill({ status: 400, contentType: 'application/json', body: JSON.stringify({ code: 'invalid_settings', error: 'refused by the test' }) })
    : route.fallback()), { times: 1 });
  await settings.getByRole('button', { name: 'Save', exact: true }).click();
  await page.waitForFunction(() => document.querySelector('#dashboard-dialog input[type="password"]')?.value === '');
  check(await page.evaluate(() => document.querySelector('#dashboard-dialog').open), 'dialog closed after a failed save');
  check(!(await page.content()).includes(pluginSecret), 'plugin password echoed after a failed save');
  await token.fill(pluginSecret);
  await settings.getByRole('button', { name: 'Save', exact: true }).click();
  await page.waitForFunction(() => !document.querySelector('#dashboard-dialog')?.open);
  await echoRow.getByRole('button', { name: 'Settings for acme.echo', exact: true }).click();
  await token.waitFor();
  check(await token.inputValue() === '' && (await settings.locator('[data-setting-type="password"]').textContent()).includes('Saved, and never shown'), 'saved plugin password not shown as write-only');
  check(await settings.getByLabel('Label', { exact: true }).inputValue() === 'from the dashboard', 'plugin setting not saved');
  await settings.screenshot({ path: `${evidence}/plugin-settings.png` });
  check(!(await page.content()).includes(pluginSecret), 'plugin password readable in the page');
  await page.keyboard.press('Escape');
  await plugins.screenshot({ path: `${evidence}/plugins-section.png` });
  passed('plugins vs web tools separated; plugin settings defaults, write-only password, blank after a failed save');

  // 6. A tool on /tools: install, then uninstall through the preview.
  await page.goto(`${DASHBOARD}/tools`);
  const tool = page.locator('.tools-catalog [data-catalog-entry="catalog-tool"]');
  await tool.waitFor({ timeout: 15000 });
  check(await page.getByRole('heading', { name: 'Installed tools', exact: true }).count() === 1, 'no separate Installed tools section');
  check(await page.locator('section.plugins').count() === 0, 'Plugins section is still mounted on /tools');
  check(await page.locator('.tools-catalog [data-catalog-entry="acme.paths"]').count() === 0, 'a catalog plugin is listed on /tools');
  dialog = await planDialog(page, tool.getByRole('button', { name: `Install Catalog tool fixture from ${first}` }), null);
  await confirmPlan(page, dialog, 'Ready', null);
  const card = page.locator('#tools-root .tool-card[data-tool-id="catalog-tool"]');
  await card.waitFor({ timeout: 15000 });
  // The catalog record list starts folded; its rows exist either way.
  await page.locator('.catalog-installed [data-installed="catalog-tool"]').waitFor({ state: 'attached', timeout: 15000 });
  await card.getByRole('button', { name: 'Details for Catalog tool fixture', exact: true }).click();
  const details = page.locator('dialog.tool-details[data-tool-id="catalog-tool"]');
  await details.getByRole('button', { name: 'Uninstall Catalog tool fixture', exact: true }).click({ timeout: 15000 });
  dialog = page.locator('dialog.catalog-uninstall[open]');
  await dialog.locator('[data-removal="catalog-tool"]').waitFor();
  await dialog.screenshot({ path: `${evidence}/uninstall-preview.png` });
  // The tool stored nothing, so there is no data to choose.
  check(await dialog.locator('[data-remove-data]').count() === 0, 'uninstall offered to delete data that does not exist');
  await dialog.getByRole('button', { name: 'Uninstall', exact: true }).click();
  await card.waitFor({ state: 'detached', timeout: 20000 });
  check(await page.locator('#tools-root .tool-card').count() === 0, 'uninstall fixture did not leave an empty tools inventory');
  // Before any offer refresh or reload, verify the real empty-inventory
  // render dismissed the details drawer on both Linux and Windows.
  await details.waitFor({ state: 'hidden', timeout: 5000 });
  passed('plans: approval + D8 review, one confirmation, load reports (process, loaded), error plan, uninstall preview');

  // 6b. A tool with a provider and an optional extra. The catalog that also
  // lists an entry for a newer vosu stays usable and names that entry.
  const newer = page.locator('.catalog-newer-host');
  await newer.locator('summary').click();
  check((await newer.locator('[data-newer-host="future-tool"]').textContent()).includes('Future tool v2.0.0 needs vosu >=99.0.0'),
    `newer-host note is incomplete: ${await newer.textContent()}`);
  check(await page.locator('[data-catalog-entry="future-tool"]').count() === 0, 'an entry for a newer vosu is offered as a card');
  const pair = page.locator('.tools-catalog [data-catalog-entry="pair-tool"]');
  dialog = await planDialog(page, pair.getByRole('button', { name: `Install Pair tool from ${first}` }), null);
  const extra = dialog.locator('[data-optional="acme.extra"]');
  check(!await extra.isChecked(), 'an optional provider is on by default');
  check(await dialog.locator('[data-plan-add="acme.extra"]').count() === 0, 'an unchosen optional provider is in the plan');
  await extra.check();
  await dialog.locator('[data-plan-add="acme.extra"]').waitFor();
  check(await extra.isChecked(), 'the chosen extra is not shown as chosen');
  await extra.uncheck();
  await dialog.locator('[data-plan-add="acme.extra"]').waitFor({ state: 'detached' });
  await extra.check();
  await dialog.locator('[data-plan-add="acme.extra"]').waitFor();
  await dialog.screenshot({ path: `${evidence}/plan-optional.png` });
  for (const approval of await dialog.locator('[data-approve]').all()) await approval.check();
  await confirmPlan(page, dialog, 'Ready', null);
  const pairCard = page.locator('#tools-root .tool-card[data-tool-id="pair-tool"]');
  await pairCard.waitFor({ timeout: 15000 });

  // 6c. Uninstalling names each package's data; only the chosen one goes.
  await pairCard.getByRole('button', { name: 'Details for Pair tool', exact: true }).click();
  await page.locator('dialog.tool-details[data-tool-id="pair-tool"]')
    .getByRole('button', { name: 'Uninstall Pair tool', exact: true }).click({ timeout: 15000 });
  dialog = page.locator('dialog.catalog-uninstall[open]');
  for (const id of ['pair-tool', 'acme.pair', 'acme.extra']) await dialog.locator(`[data-removal="${id}"]`).waitFor();
  for (const id of ['acme.pair', 'acme.extra']) {
    check(!await dialog.locator(`[data-remove-data="${id}"]`).isChecked(), `${id}: deleting data is preselected`);
    check(/plugins[/\\]acme\.\w+ · 2\.0 kB/.test(await dialog.locator(`[data-removal="${id}"] .catalog-data__paths`).first().textContent()),
      `${id}: the data folder or its size is not named`);
  }
  // Saved settings are a choice of their own, and say what they can hold.
  check(await dialog.locator('[data-remove-settings="acme.pair"]').count() === 0, 'settings are offered for a plugin that saved none');
  const settingsChoice = dialog.locator('[data-remove-settings="acme.extra"]');
  check(!await settingsChoice.isChecked(), 'deleting saved settings is preselected');
  const extraText = await dialog.locator('[data-removal="acme.extra"]').textContent();
  check(extraText.includes('including any passwords and API keys') && extraText.includes('2 saved settings in '),
    `the settings choice does not say what it deletes: ${extraText}`);
  check(!extraText.includes(pluginSecret), 'a saved secret is shown in the uninstall dialog');
  await dialog.getByRole('button', { name: 'Uninstall, keep data and settings', exact: true }).waitFor();
  await dialog.locator('[data-remove-data="acme.pair"]').check();
  await dialog.screenshot({ path: `${evidence}/uninstall-data.png` });
  await dialog.getByRole('button', { name: 'Uninstall and delete selected', exact: true }).click();
  await pairCard.waitFor({ state: 'detached', timeout: 20000 });
  await dialog.waitFor({ state: 'detached', timeout: 20000 });

  // 6d. What stayed is listed on /plugins and can be deleted there.
  await page.goto(`${DASHBOARD}/plugins`);
  const leftover = page.locator('#catalog-leftover');
  await leftover.waitFor({ timeout: 15000 });
  await leftover.locator('summary').click();
  check(await leftover.locator('[data-leftover]').count() === 1, 'leftover data is not exactly the kept data');
  await leftover.screenshot({ path: `${evidence}/leftover-data.png` });
  const openLeftover = async () => {
    await leftover.getByRole('button', { name: 'Delete what acme.extra left behind', exact: true }).click();
    dialog = page.locator('dialog.catalog-leftover[open]');
    await dialog.waitFor();
    check(await dialog.getByRole('button', { name: 'Delete selected', exact: true }).isDisabled(), 'leftovers can be deleted without a choice');
  };
  await openLeftover();
  check(/plugins[/\\]acme\.extra/.test(await dialog.textContent()), 'the confirmation does not name the folder');
  await dialog.locator('[data-remove-data="acme.extra"]').check();
  await dialog.screenshot({ path: `${evidence}/leftover-delete.png` });
  await dialog.getByRole('button', { name: 'Delete selected', exact: true }).click();
  await dialog.waitFor({ state: 'detached', timeout: 15000 });
  // Only the data went: the saved settings are still listed, on their own.
  await page.waitForFunction(() => document.querySelector('[data-leftover="acme.extra"]')?.textContent.includes('.bin') === false
    && !/plugins[/\\]acme\.extra/.test(document.querySelector('[data-leftover="acme.extra"]')?.textContent ?? ''));
  check((await leftover.locator('[data-leftover="acme.extra"]').textContent()).includes('2 saved settings in '), 'deleting the data took the settings with it');
  await openLeftover();
  check(await dialog.locator('[data-remove-data]').count() === 0, 'data that is gone is still offered');
  await dialog.locator('[data-remove-settings="acme.extra"]').check();
  await dialog.getByRole('button', { name: 'Delete selected', exact: true }).click();
  await leftover.waitFor({ state: 'hidden', timeout: 15000 });
  passed('pairs: newer-host note, optional extra off by default, separate data and settings choices, leftovers');

  // 7. Game offer for the running matched process on /plugins: review only.
  await page.goto(`${DASHBOARD}/plugins`);
  const offer = page.locator('.catalog-offers [data-offer="acme.game"]');
  for (let attempt = 0; attempt < 20 && !await offer.count(); attempt += 1) {
    await page.waitForTimeout(1500);
    await page.reload();
  }
  await offer.waitFor({ timeout: 5000 });
  await page.locator('.catalog-offers').screenshot({ path: `${evidence}/game-offer.png` });
  dialog = await planDialog(page, offer.getByRole('button', { name: 'Review adding support for acme.game' }), 'game-offer-plan');
  check((await dialog.textContent()).includes('Requested'), 'offer plan is not a requested add');
  await dialog.getByRole('button', { name: 'Cancel', exact: true }).click();

  // 8. An overlay from the Available page.
  await page.goto(`${DASHBOARD}/available`);
  const overlay = page.locator('.catalog-card--source[data-source-overlay="catalog-overlay"]');
  dialog = await planDialog(page, overlay.getByRole('button', { name: 'Install Catalog overlay fixture' }), null);
  await confirmPlan(page, dialog, 'Ready', null);
  await overlay.getByText('Installed', { exact: true }).waitFor({ timeout: 15000 });
  await overlay.screenshot({ path: `${evidence}/overlay-installed.png` });

  // 8b. The Overlays page lists settings of overlays that are gone. The one
  // just installed has saved settings too, and is not listed.
  await page.goto(`${DASHBOARD}/`);
  const overlayLeftover = page.locator('#catalog-leftover');
  await overlayLeftover.waitFor({ timeout: 15000 });
  await overlayLeftover.locator('summary').click();
  check(await overlayLeftover.locator('summary h2').textContent() === 'Data and settings of removed overlays', 'the Overlays page does not say whose leftovers it lists');
  const gone = overlayLeftover.locator('[data-leftover]');
  check(await gone.count() === 1 && await gone.getAttribute('data-leftover') === 'gone-overlay',
    `the leftovers are not exactly the removed overlay: ${await overlayLeftover.textContent()}`);
  check((await gone.textContent()).split('gone-overlay.settings.values.toml').length === 3, 'a settings profile of the removed overlay is not named');
  check(!(await page.content()).includes(pluginSecret), 'a saved overlay secret is shown');
  await overlayLeftover.getByRole('button', { name: 'Delete what gone-overlay left behind', exact: true }).click();
  dialog = page.locator('dialog.catalog-leftover[open]');
  await dialog.waitFor();
  check(await dialog.locator('[data-remove-data]').count() === 0, 'data is offered for an overlay that stored none');
  const goneSettings = dialog.locator('[data-remove-settings="gone-overlay"]');
  check(!await goneSettings.isChecked() && await dialog.getByRole('button', { name: 'Delete selected', exact: true }).isDisabled(), 'deleting overlay settings is preselected');
  await goneSettings.check();
  await dialog.screenshot({ path: `${evidence}/leftover-overlay.png` });
  await dialog.getByRole('button', { name: 'Delete selected', exact: true }).click();
  await overlayLeftover.waitFor({ state: 'hidden', timeout: 15000 });

  // 9. Untrust while acme.echo runs in-process: revocation pending restart.
  // The UI must say it is still running, never that it stopped.
  ({ row, toggle } = await trustToggle(page, first));
  await changeSource(page, first, 'trust', 'trusted', false, () => toggle.click());
  const toast = page.locator('#toast .toast__message');
  await page.waitForFunction(() => document.querySelector('#toast .toast__message')?.textContent.includes('restart vosu'));
  const untrusted = await toast.textContent();
  check(untrusted.includes('acme.echo is still running inside vosu'), `untrust notice hides the running plugin: ${untrusted}`);
  check(!/stopped|unloaded\./i.test(untrusted), `untrust notice claims the code stopped: ${untrusted}`);
  const banner = page.locator('#catalog-restart');
  await page.reload();
  await banner.waitFor({ state: 'visible', timeout: 15000 });
  check((await banner.textContent()).includes('acme.echo'), 'pending-restart banner does not name acme.echo');
  await page.screenshot({ path: `${evidence}/pending-restart.png` });
  await page.goto(`${DASHBOARD}/plugins`);
  const pendingRow = page.locator('section.plugins [data-catalog-plugin="acme.echo"][data-state="pending_restart"]');
  await pendingRow.waitFor({ timeout: 15000 });
  const pendingText = await pendingRow.textContent();
  for (const fact of ['Revocation pending restart', 'still loaded and running inside vosu', 'vosu does not restart for you']) {
    check(pendingText.includes(fact), `pending row lacks "${fact}": ${pendingText}`);
  }
  check(await pendingRow.locator('.plugin-row__facts').textContent() === 'Inside vosu · Untrusted source',
    `pending row lacks its runtime and untrusted source: ${pendingText}`);
  await pendingRow.screenshot({ path: `${evidence}/plugin-pending-restart.png` });
  passed('offers, overlay install, truthful untrust notice and the pending-restart banner and row shown');
  if (errors.length) throw new Error(errors.join('\n'));
  await context.close();

  // Light theme: the same management surfaces.
  const light = await themed('light');
  await light.page.goto(`${DASHBOARD}/settings`);
  await light.page.locator('#catalog-sources .catalog-source-row').first().waitFor();
  await light.page.locator('#catalog-sources').screenshot({ path: `${evidence}/sources-light.png` });
  await light.page.goto(`${DASHBOARD}/tools`);
  await light.page.locator('.tools-catalog [data-catalog-entry="catalog-tool"]').waitFor({ timeout: 15000 });
  await light.page.screenshot({ path: `${evidence}/tools-light.png`, fullPage: true });
  await light.page.goto(`${DASHBOARD}/plugins`);
  await light.page.locator('.tools-catalog [data-catalog-entry="acme.paths"]').waitFor({ timeout: 15000 });
  await light.page.screenshot({ path: `${evidence}/plugins-light.png`, fullPage: true });
  if (light.errors.length) throw new Error(light.errors.join('\n'));
  await light.context.close();
  passed('light theme: source, tool and plugin management surfaces');
} finally { await browser.close(); }
for (const sentinel of [username, password, pluginSecret]) {
  check(!JSON.stringify(diagnostics).includes(sentinel), 'browser diagnostics leaked a secret');
}
browserReceipt('tool_catalog_browser.mjs', cases.length, diagnostics);
