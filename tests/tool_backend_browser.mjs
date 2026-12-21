// Headless companion to tool_backend_smoke.py: what a user does with a tool
// that has a native backend, on the real dashboard and in the tool's own page.
import { mkdir } from 'node:fs/promises';
import { pathToFileURL } from 'node:url';
import { browserReceipt, watchBrowser } from './browser_diagnostics.mjs';
import { rowAction } from './dashboard_ux_r2_browser.mjs';

const [modulePath, evidence, phase, source, ...extra] = process.argv.slice(2);
if (!modulePath || !evidence || !phase || !source) {
  throw new Error('Usage: node tool_backend_browser.mjs <playwright index.mjs> <evidence> <phase> <source>');
}
const DASHBOARD = 'http://127.0.0.1:25151';
const TOOL = 'hello-backend';
const { chromium } = await import(pathToFileURL(modulePath).href);
await mkdir(evidence, { recursive: true });
const browser = await chromium.launch({ headless: true, args: ['--disable-gpu'], executablePath: process.env.VOSU_CHROMIUM || undefined });
const check = (condition, message) => { if (!condition) throw new Error(`${phase}: ${message}`); };
const diagnostics = [];
const context = await browser.newContext({ viewport: { width: 1440, height: 1100 } });
watchBrowser(context, diagnostics);
const page = await context.newPage();
const errors = [];
context.on('page', (opened) => opened.on('pageerror', (error) => errors.push(error.message)));
page.on('pageerror', (error) => errors.push(error.message));
await page.goto(`${DASHBOARD}/tools`);

const card = page.locator(`#tools-root > [data-tool-id="${TOOL}"]`);
const shot = (name, target = page) => target.screenshot({ path: `${evidence}/${phase}-${name}.png` });

// The review of one plan, from the button that asks for it to its outcome.
async function review(open, { approval, contains = [], answer }) {
  await open();
  const dialog = page.locator('dialog.catalog-plan[open]');
  await dialog.waitFor({ timeout: 15000 });
  const text = await dialog.textContent();
  for (const fact of contains) check(text.includes(fact), `the review lacks "${fact}": ${text}`);
  check(!/plugin/i.test(await dialog.locator(`[data-plan-add="${TOOL}"]`).textContent()), 'the review calls the native code a plugin');
  const confirm = dialog.getByRole('button', { name: /^(Install|Update|Reinstall|Use)/ });
  const approve = dialog.locator(`[data-approve="${TOOL}"]`);
  check(await approve.count() === (approval ? 1 : 0), approval ? 'no approval is asked for' : 'an approval is asked for again');
  if (approval) {
    check(await confirm.isDisabled(), 'it can be confirmed without the approval');
    await approve.check();
  }
  if (answer) {
    check(await confirm.isDisabled(), 'the data question can be skipped');
    await dialog.getByRole('radio', { name: answer }).check();
  }
  await shot('review', dialog);
  await confirm.click();
  const outcome = dialog.locator('.catalog-outcome, .catalog-failures:not(.catalog-plan__errors)');
  await outcome.first().waitFor({ timeout: 45000 });
  const result = await outcome.first().textContent();
  // What the dialog says and what the card says come from one source.
  check(result.includes('Hello backend') && result.includes('Ready'), `the outcome is not Ready: ${result}`);
  await shot('outcome', dialog);
  await dialog.getByRole('button', { name: 'Close', exact: true }).click();
}

// Opens the tool as a user does and lets its page call the native code.
async function openAndGreet(version) {
  const open = card.getByRole('button', { name: /^Open/ });
  await open.waitFor({ timeout: 15000 });
  const [opened] = await Promise.all([context.waitForEvent('page'), open.click()]);
  await opened.locator('#run:enabled').waitFor({ timeout: 15000 });
  check((await opened.locator('.v-bar__title').textContent()).endsWith(version), `not version ${version}`);
  await opened.fill('#name', 'browser');
  await opened.click('#run');
  await opened.locator('#answer').filter({ hasText: 'Hello, browser! This is native code in process' }).waitFor({ timeout: 15000 });
  await shot('page', opened);
  return opened;
}

const available = page.locator(`.tools-catalog [data-catalog-entry="${TOOL}"]`);
if (phase === 'install') {
  const install = available.getByRole('button', { name: `Install Hello backend from ${source}` });
  await review(() => install.click(), { approval: true, contains: ['Say hello', source] });
  await openAndGreet('0.1.0');
  // Another tool's page asks for the same action through its own bridge.
  const outsider = page.locator('#tools-root > [data-tool-id="outsider"]').getByRole('button', { name: /^Open/ });
  const [other] = await Promise.all([context.waitForEvent('page'), outsider.click()]);
  await other.waitForURL('**/tools/outsider/**');
  const refused = await other.evaluate(async (action) => {
    const { vosu } = await import('/tools/_host/v2/bridge.js');
    await vosu.ready;
    const ask = (id) => vosu.invoke(id, { name: 'outsider' }, { session: null }).then(
      (value) => ({ value }), (error) => ({ code: error.code, message: error.message }));
    return [vosu.canWrite, await ask(action), await ask(`${action}.missing`)];
  }, `tool.${TOOL}.greet`);
  check(refused[0] === true, 'the outsider has no session, so its refusal proves nothing');
  check(refused[1].value === undefined && JSON.stringify(refused[1]) === JSON.stringify(refused[2]),
    `another tool reached the backend or learned something: ${JSON.stringify(refused)}`);
} else if (phase === 'page-update') {
  const update = available.getByRole('button', { name: `Update Hello backend from ${source}` });
  await review(() => update.click(), { approval: false, contains: ['Native code: the same as now', 'vosu.play'] });
  await openAndGreet('0.2.0');
} else if (phase === 'native-update') {
  const update = available.getByRole('button', { name: `Update Hello backend from ${source}` });
  await review(() => update.click(), { approval: true, contains: ['Native code: changed, so it needs your approval'] });
  await openAndGreet('0.3.0');
} else if (phase === 'reinstall') {
  await card.getByText('Files changed').first().waitFor({ timeout: 15000 });
  await shot('card', card);
  await review(() => card.getByRole('button', { name: 'Reinstall Hello backend' }).click(), { approval: false });
  await openAndGreet('0.3.0');
} else if (phase === 'approve-local') {
  await card.getByRole('button', { name: 'Review and approve Hello backend' }).click();
  const dialog = page.getByRole('dialog', { name: 'Approve Hello backend?' });
  await dialog.waitFor({ timeout: 15000 });
  await shot('review', dialog);
  for (const box of await dialog.getByRole('checkbox').all()) await box.check();
  await dialog.getByRole('button', { name: /^Approve/ }).click();
  await openAndGreet('0.5.0');
} else if (phase === 'settings') {
  const [secret] = extra;
  const settings = async () => {
    await rowAction(card, '[data-tool-action="settings"]');
    const dialog = page.locator('#dashboard-dialog');
    await dialog.getByRole('switch', { name: 'Compact list' }).waitFor({ timeout: 15000 });
    return dialog;
  };
  const saved = () => page.locator('#toast .toast__message').filter({ hasText: 'Saved Hello backend settings.' }).last().waitFor({ timeout: 15000 });
  let dialog = await settings();
  check((await dialog.locator('[data-setting-id="token"]').textContent()).includes('Nothing saved.'), 'a secret nobody saved looks saved');
  await dialog.getByRole('switch', { name: 'Compact list' }).click();
  await dialog.getByLabel('API token', { exact: true }).fill(secret);
  await dialog.getByLabel('Rate', { exact: true }).fill('5');
  await dialog.getByRole('button', { name: 'Save', exact: true }).click();
  await saved();
  await page.reload();
  dialog = await settings();
  check((await dialog.locator('[data-setting-id="token"]').textContent()).includes('Saved, and never shown'), 'the saved secret is not marked');
  check(await dialog.getByLabel('Rate', { exact: true }).inputValue() === '5', 'the native half was not saved');
  check(!(await page.content()).includes(secret), 'the secret came back');
  await shot('dialog', dialog);
} else if (phase === 'delete-data') {
  await card.getByRole('button', { name: 'Choose what happens to the data of Hello backend' }).click();
  const dialog = page.getByRole('dialog', { name: 'Stored data of Hello backend' });
  await dialog.waitFor({ timeout: 15000 });
  await dialog.getByRole('radio', { name: 'Delete it' }).check();
  await shot('question', dialog);
  await dialog.getByRole('button', { name: 'Delete the data', exact: true }).click();
  await openAndGreet('0.6.0');
} else if (phase === 'replace') {
  const [broken, build] = extra;
  const replace = async (file, handOver) => {
    const [chooser] = await Promise.all([
      page.waitForEvent('filechooser', { timeout: 15000 }), rowAction(card, '[data-tool-action="replace-local"]'),
    ]);
    await chooser.setFiles(file);
    const dialog = page.getByRole('dialog', { name: 'Replace Hello backend with a local build?' });
    await dialog.waitFor({ timeout: 15000 });
    check(await dialog.locator('[data-data-handover]').count() === (handOver ? 1 : 0), 'the dialog is wrong about the data');
    await shot(`dialog-${file.split('/').pop()}`, dialog);
    await dialog.getByRole('button', { name: /^Replace Hello backend with/ }).click();
  };
  const toast = (text) => page.locator('#toast .toast__message').filter({ hasText: text }).waitFor({ timeout: 45000 });
  await replace(broken, true);
  await toast('did not start, so the previous version is back');
  await openAndGreet('0.1.0');
  await replace(build, true);
  await toast('Replaced Hello backend with build.zip.');
  await openAndGreet('7.0.0');
  await card.getByText('Local build').first().waitFor({ timeout: 15000 });
  await shot('card', card);
} else if (phase === 'catalog-version') {
  await review(() => rowAction(card, '[data-tool-action="catalog-version"]'), {
    approval: false, contains: ['Your local build stored this'], answer: /^Let the version from/,
  });
  await openAndGreet('0.1.0');
} else {
  throw new Error(`unknown phase ${phase}`);
}
check(errors.length === 0, `page errors: ${errors.join('; ')}`);
await context.close();
await browser.close();
browserReceipt('tool_backend_browser.mjs', 1, diagnostics);
