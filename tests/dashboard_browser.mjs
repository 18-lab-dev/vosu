// Browser checks for tests/dashboard_smoke.py (isolated daemon on 25150/25151):
//   node tests/dashboard_browser.mjs <playwright index.mjs> <evidence dir> <ZIP fixture dir>
// 1. Text baselines in the header and the status strip agree within 0.5 px.
// 2. Every control of every card on the Overlays, Available and Tools grids
//    is reachable by keyboard: arrows between cards, Tab into a card.
// 3. The dashboard's own previews are not counted as connected sources,
//    while the same overlay opened directly is.
// 4. Every page's head (title, search) sits at the same place, and Settings'
//    save state is empty at rest, shows "Saved" after a save and then
//    disappears (at once with reduced motion), and keeps "Unsaved changes"
//    while a network field waits for Apply.
// 5. The status strip joins core diagnostics with API v1 session summaries.
// 6. The update notice follows DashboardStatus.update: minor and major copy,
//    major consent, and a release link only for an http(s) URL.
// 7. Settings fills from SettingsView without saving anything, and a failed
//    SettingsView read replaces the form with an alert.
// 8. Tools are 2.0 web tools: Ready, Blocked and legacy Disabled cards, a
//    launch through the single-use exchange, and no request to a deleted
//    service-era tool route from any page.
import fs from 'node:fs';
import {browserReceipt, watchBrowser} from './browser_diagnostics.mjs';
import {rowAction, runUxR2Checks} from './dashboard_ux_r2_browser.mjs';
import {runImportChecks} from './dashboard_import_browser.mjs';
import {runScaleChecks} from './dashboard_scale_browser.mjs';

const [modulePath, evidence, importFixtures] = process.argv.slice(2);
if (!modulePath || !evidence || !importFixtures) throw new Error('Usage: node dashboard_browser.mjs <playwright index.mjs> <evidence directory> <ZIP fixture directory>');
const {pathToFileURL} = await import('node:url');
const { chromium } = await import(pathToFileURL(modulePath).href);
fs.mkdirSync(evidence, { recursive: true });
const OVERLAY = 'http://127.0.0.1:25150';
const DASHBOARD = 'http://127.0.0.1:25151';
const TOLERANCE = 0.5;
// Service-era tool routes deleted in 2.0 (A7.2); the dashboard must never call them.
const DELETED_TOOL_ROUTE = /^\/api\/tools\/[^/]+\/(start|stop|restart|open-data|clear-cache|logs|autostart)$/;
const report = { baselines: [], keyboard: [], previews: {}, heads: [], saveState: [], toolStatuses: [] };
const failures = [];
const diagnostics = [];
const check = (condition, message) => { if (!condition) failures.push(message); };

const browser = await chromium.launch({
  headless: true,
  executablePath: process.env.VOSU_CHROMIUM || undefined,
  args: ['--host-resolver-rules=MAP tools.invalid 127.0.0.1'],
});

async function open(path, { theme = 'dark', width = 1280, height = 900, reducedMotion = 'no-preference' } = {}) {
  const context = await browser.newContext({
    viewport: { width, height }, reducedMotion,
    storageState: { cookies: [], origins: [{ origin: DASHBOARD, localStorage: [{ name: 'vosu.theme.v1', value: theme }] }] },
  });
  watchBrowser(context, diagnostics);
  const page = await context.newPage();
  page.on('pageerror', (error) => failures.push(`${path}: page error ${error.message}`));
  // The 2.0 Tools page never calls a deleted service-era tool route.
  page.on('request', (request) => {
    const route = new URL(request.url()).pathname;
    if (DELETED_TOOL_ROUTE.test(route)) failures.push(`${path}: requested deleted ${request.method()} ${route}`);
  });
  await page.goto(DASHBOARD + path, { waitUntil: 'networkidle' });
  await page.waitForTimeout(800);
  return { context, page };
}

// The y of each element's first text line's baseline: a zero-height
// inline-block at the end of a span wrapped around its first text node sits
// on that line's baseline.
function measureBaselines(page, selectors) {
  return page.evaluate((list) => list.map((selector) => {
    const element = document.querySelector(selector);
    if (!element) return [selector, null];
    const walker = document.createTreeWalker(element, NodeFilter.SHOW_TEXT, {
      acceptNode: (node) => (node.textContent.trim() ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_SKIP),
    });
    const text = walker.nextNode();
    if (!text) return [selector, null];
    const wrapper = document.createElement('span');
    const probe = document.createElement('span');
    probe.style.cssText = 'display:inline-block;width:0;height:0;vertical-align:baseline';
    text.replaceWith(wrapper);
    wrapper.append(text, probe);
    const y = probe.getBoundingClientRect().bottom;
    wrapper.replaceWith(text);
    return [selector, Math.round(y * 100) / 100];
  }), selectors);
}

async function baselines(name, page, selectors) {
  const values = await measureBaselines(page, selectors);
  const ys = values.map(([, y]) => y);
  check(ys.every((y) => y !== null), `${name}: missing element ${JSON.stringify(values)}`);
  const spread = Math.max(...ys) - Math.min(...ys);
  report.baselines.push({ name, spread: Math.round(spread * 100) / 100, values });
  check(spread <= TOLERANCE, `${name}: baselines differ by ${spread.toFixed(2)} px ${JSON.stringify(values)}`);
}

for (const theme of ['dark', 'light']) {
  for (const width of [1280, 1920]) {
    const { context, page } = await open('/', { theme, width });
    await baselines(`header ${theme} ${width}`, page,
      ['.brand-name', '.brand-sub', '.nav-link[aria-current] .nav-label', '.nav-link:not([aria-current]) .nav-label', 'a.header-link']);
    // The update chip is the cell that once sat lower; show it as an update
    // would, with the notice put off.
    await page.evaluate(() => {
      document.querySelector('#update-notice').hidden = true;
      const chip = document.querySelector('.status-update');
      chip.hidden = false;
      chip.textContent = '9.9.9 available';
    });
    await baselines(`status strip ${theme} ${width}`, page,
      ['.status-cell .status-key', '#attachment-status', '.status-cell--version .status-value', '.status-update']);
    await page.screenshot({ path: `${evidence}/header-${theme}-${width}.png`, clip: { x: 0, y: 0, width, height: 120 } });
    await context.close();
  }
}

// Walks one card grid with the keyboard only (after focusing its single
// Tab stop): Tab through each card's controls, back with Shift+Tab, then
// ArrowRight to the next card.
async function walkGrid(name, page, gridSelector, cardSelector) {
  const cards = () => page.evaluate(([grid, card]) => {
    const container = document.querySelector(grid);
    return container ? [...container.children].filter((item) => item.matches(card) && !item.hidden).length : 0;
  }, [gridSelector, cardSelector]);
  const count = await cards();
  const result = { name, cards: count, reached: 0, controls: 0 };
  report.keyboard.push(result);
  check(count > 1, `${name}: expected more than one card, found ${count}`);
  if (!count) return;
  const state = (index) => page.evaluate(([grid, card, at]) => {
    const items = [...document.querySelector(grid).children].filter((item) => item.matches(card) && !item.hidden);
    const current = items[at];
    const controls = [...current.querySelectorAll('a[href], button, input, select, textarea')]
      .filter((element) => element.tabIndex >= 0 && element.getClientRects().length && !element.closest('[popover]'));
    controls.forEach((element, position) => { element.dataset.walk = `${at}:${position}`; });
    return { onCard: document.activeElement === current, controls: controls.length };
  }, [gridSelector, cardSelector, index]);
  const active = () => page.evaluate(() => document.activeElement?.dataset.walk ?? null);
  // Enter the grid through its one Tab stop.
  await page.evaluate(([grid, card]) => [...document.querySelector(grid).children].find((item) => item.matches(card) && item.tabIndex === 0)?.focus(), [gridSelector, cardSelector]);
  for (let index = 0; index < count; index += 1) {
    const { onCard, controls } = await state(index);
    check(onCard, `${name}: card ${index + 1} did not take focus`);
    if (!onCard) break;
    result.reached += 1;
    const seen = new Set();
    for (let step = 0; step < controls; step += 1) {
      await page.keyboard.press('Tab');
      const walk = await active();
      if (walk?.startsWith(`${index}:`)) seen.add(walk);
    }
    result.controls += seen.size;
    check(seen.size === controls, `${name}: card ${index + 1} reached ${seen.size} of ${controls} controls by Tab`);
    for (let step = 0; step < controls; step += 1) await page.keyboard.press('Shift+Tab');
    if (index < count - 1) await page.keyboard.press('ArrowRight');
  }
  check(result.reached === count, `${name}: reached ${result.reached} of ${count} cards`);
}

{
  const { context, page } = await open('/', { height: 1400 });
  await walkGrid('Overlays', page, '#counter-results', '.counter-card');
  await context.close();
}
{
  const { context, page } = await open('/available', { height: 1400 });
  await page.waitForSelector('.catalog-card--source', { timeout: 15000 }).catch(() => {});
  await walkGrid('Available', page, '#counter-results', '.counter-card');
  await context.close();
}
{
  const { context, page } = await open('/tools', { height: 1400 });
  await page.waitForSelector('#tools-root > .tool-card');
  await walkGrid('Tools installed', page, '#tools-root', '.tool-card');
  await page.waitForSelector('.tools-catalog .tools-root > .tool-card', { timeout: 15000 }).catch(() => {});
  await walkGrid('Tools available', page, '.tools-catalog .tools-root', '.tool-card');
  await context.close();
}

// 2.0 web tools: a servable tool is Ready and opens through the single-use
// launch exchange, an unmet `requires` is Blocked, and a 1.x `tool.toml`
// package is Disabled with needs-2.0-update. No card or drawer offers a
// service control.
for (const theme of ['dark', 'light']) {
  const { context, page } = await open('/tools', { theme, width: 1920, height: 1080 });
  await page.waitForSelector('#tools-root > .tool-card');
  const card = (id) => page.locator(`#tools-root > [data-tool-id="${id}"]`);
  const label = (id) => card(id).locator('.tool-card__status > span').nth(1);
  const expectations = [['fixture-v2', 'Ready'], ['fixture-v2-two', 'Ready'], ['fixture-v2-blocked', 'Blocked'], ['fixture', 'Disabled']];
  for (const [id, expected] of expectations) {
    check(await label(id).textContent() === expected, `${theme}: ${id} must show ${expected}`);
  }
  const views = await page.evaluate(async () => (await fetch('/api/tools').then((r) => r.json())).tools);
  check(views.find((v) => v.id === 'fixture-v2').status === 'running', `${theme}: fixture-v2 must be servable`);
  check(views.find((v) => v.id === 'fixture-v2-blocked').status === 'blocked', `${theme}: unmet requires must block`);
  check(views.find((v) => v.id === 'fixture').status_detail === 'needs-2.0-update', `${theme}: legacy package must need the 2.0 update`);
  check((await card('fixture-v2').locator('.package-dependencies').textContent()) === 'Requires: API v1 fixture (running)',
    `${theme}: tool card must name its required plugin`);
  check((await card('fixture-v2-blocked').locator('.package-dependencies').textContent()).includes('action:test.api.fixture.missing (missing)'),
    `${theme}: a missing capability must be distinguished from a disabled plugin`);
  check(await card('fixture-v2-blocked').locator('[data-tool-action="launch"]').count() === 0, `${theme}: a blocked tool must not offer Open`);
  check(await card('fixture').locator('[data-tool-action="launch"], [data-tool-action="enable"], [data-tool-action="trust"]').count() === 0,
    `${theme}: a legacy package offers no launch, enable or trust`);
  report.toolStatuses.push({ theme, labels: await Promise.all(expectations.map(async ([id]) => [id, await label(id).textContent()])) });
  await page.screenshot({ path: `${evidence}/tool-statuses-${theme}-1920.png` });
  await page.setViewportSize({ width: 1440, height: 1080 });
  await page.screenshot({ path: `${evidence}/tool-statuses-${theme}-1440.png` });

  const popup = context.waitForEvent('page', { timeout: 15000 });
  const launched = page.waitForResponse((response) => response.url().endsWith('/api/tools/fixture-v2/launch'), { timeout: 15000 });
  await card('fixture-v2').locator('[data-tool-action="launch"]').click();
  const tool = await popup;
  check((await launched).status() === 200, `${theme}: launch must succeed`);
  await tool.waitForFunction(() => document.documentElement.dataset.ready === 'true', null, { timeout: 15000 });
  check(new URL(tool.url()).pathname === '/tools/fixture-v2/', `${theme}: launch must open the tool UI, got ${tool.url()}`);
  check(new URL(tool.url()).hash === '', `${theme}: the bridge must consume the launch fragment`);
  check(await tool.title() === 'M3 browser fixture', `${theme}: the tool page must load`);
  await tool.close();

  await card('fixture-v2-blocked').locator('[data-tool-action="details"]').click();
  const drawer = page.locator('dialog.tool-details');
  check(await drawer.locator('.tool-status').textContent() === 'Blocked', `${theme}: Details must show the blocked status`);
  check(await drawer.locator('.tool-dependency[data-satisfied="false"]').count() > 0, `${theme}: Details must list the unmet requirement`);
  check(await drawer.locator('a[href="/plugins"]').count() > 0, `${theme}: Details must link to Review in Plugins for unmet requirements`);
  check(await card('fixture-v2-blocked').locator('.tool-card__blocker').isVisible(), `${theme}: blocked card must show 1-line blocker summary`);
  check(await card('fixture-v2-blocked').locator('a[href="/plugins"]').count() === 1, `${theme}: blocked card must show Review in Plugins link`);
  check((await card('fixture').locator('.tool-card__blocker').textContent()) === 'Needs a 2.0 update from the catalog',
    `${theme}: legacy card must format needs-2.0-update cleanly`);
  check(await card('fixture').locator('a[href="/plugins"]').count() === 0, `${theme}: legacy card must not show Review in Plugins link`);
  check(await page.locator('[data-tool-action="start"], [data-tool-action="stop"], [data-tool-action="restart"], [data-tool-action="logs"], [data-tool-action="data"]').count() === 0,
    `${theme}: no service controls`);
  check(await page.locator('section.plugins').count() === 0, `${theme}: /tools must not render the Plugins section`);
  await context.close();
}

// A native tray deep link opens a real dashboard launch in its original tab.
{
  const { context, page } = await open('/tools?launch=fixture-v2');
  await page.waitForFunction(() => document.documentElement.dataset.ready === 'true');
  check(new URL(page.url()).pathname === '/tools/fixture-v2/', 'tray link must launch the requested tool');
  check(new URL(page.url()).hash === '', 'tray link launch must consume the bridge fragment');
  check(context.pages().length === 1, 'tray link must not require a popup');
  await context.close();

  const crossOrigin = await browser.newContext();
  const overlayPage = await crossOrigin.newPage();
  await overlayPage.goto(`${OVERLAY}/api/v1/sessions`);
  await Promise.all([
    overlayPage.waitForURL(`${DASHBOARD}/tools`),
    overlayPage.evaluate((target) => { location.href = target; }, `${DASHBOARD}/tools?launch=fixture-v2`),
  ]);
  await overlayPage.waitForSelector('#tools-root > .tool-card');
  check(new URL(overlayPage.url()).pathname === '/tools', 'overlay navigation must not automatically launch a tool');
  await crossOrigin.close();
}

// Separate Plugins tab (/plugins): renders installed/bundled plugins, updates
// the Plugins tab badge and filters rows without mixing in web tools.
for (const theme of ['dark', 'light']) {
  const { context, page } = await open('/plugins', { theme, width: 1440, height: 1080 });
  await page.waitForSelector('#plugins-root section.plugins .plugin-row[data-plugin-id="test.api.fixture"]');
  const fixture = page.locator('.plugin-row[data-plugin-id="test.api.fixture"]');
  const usedBy = fixture.locator('.package-used-by');
  const toolLink = usedBy.getByRole('link', { name: 'M3 browser fixture', exact: true });
  check((await usedBy.textContent()).includes('Used by: M3 browser fixture (tool)'), `${theme}: plugin names its tool`);
  check(await toolLink.getAttribute('href') === '/tools?focus=fixture-v2', `${theme}: tool usage links to its card`);
  check((await usedBy.textContent()).includes('Overlay 0 (overlay, optional)'), `${theme}: plugin marks optional overlay users`);
  check(await page.locator('.nav-link[data-page="plugins"][aria-current="page"]').count() === 1,
    `${theme}: /plugins must mark the Plugins nav tab current`);
  check(await page.locator('#tools-root').count() === 0, `${theme}: /plugins must not render #tools-root`);
  const bundled = page.locator('#plugins-root details.plugins-bundled');
  check(await bundled.isVisible(), `${theme}: /plugins must show bundled plugins disclosure`);
  await bundled.locator('summary').click();
  check(await bundled.locator('.plugin-row[data-plugin-id="vosu.osu"]').count() === 1,
    `${theme}: bundled plugins must include vosu.osu`);
  const pluginCount = Number(await page.locator('[data-count="plugins"]').textContent());
  check(Number.isInteger(pluginCount) && pluginCount >= 2, `${theme}: plugins count badge must reflect loaded plugins, got ${pluginCount}`);
  await page.locator('#counter-search').fill('test.api.fixture');
  check(await page.locator('#plugins-root .plugin-row[data-plugin-id="test.api.fixture"]').isVisible(),
    `${theme}: plugin search must keep matching plugin visible`);
  check(await bundled.isHidden(), `${theme}: plugin search must hide non-matching bundled plugins`);
  await page.locator('#counter-search').fill('');
  await page.screenshot({ path: `${evidence}/plugins-${theme}-1440.png`, fullPage: true });
  if (theme === 'dark') {
    await usedBy.getByRole('link', { name: 'Overlay 0' }).click();
    await page.waitForURL('**/?focus=fixture-overlay');
    const overlay = page.locator('[data-overlay-package="fixture-overlay"]');
    check((await overlay.locator('.package-dependencies').textContent()) === 'Requires: osu! (running) · Optional: API v1 fixture (running)',
      'Overlay shows required bundled and optional installed plugin');
    check(await overlay.evaluate((card) => card === document.activeElement), 'Overlay usage link focuses the named card');
    await page.screenshot({ path: `${evidence}/overlays-dependencies.png` });
    await overlay.getByRole('link', { name: 'osu!', exact: true }).click();
    await page.locator('details.plugins-bundled .plugin-row[data-plugin-id="vosu.osu"]').waitFor({ state: 'visible' });
  }
  await context.close();
}

// Cover every 2.0 status label without changing the host status contract.
{
  const { context, page } = await open('/tools');
  const base = await page.evaluate(async () => (await fetch('/api/tools').then((r) => r.json())).tools[0]);
  const labels = { running: 'Ready', blocked: 'Blocked', untrusted: 'Untrusted', disabled: 'Disabled', invalid: 'Invalid' };
  const tools = Object.keys(labels).map((status) => ({
    ...base, id: `status-${status}`, name: `web ${status}`, status,
    fixture: false, status_detail: null,
    trusted: status !== 'untrusted', enabled: status !== 'disabled',
    requires: [{ id: 'field:vosu.osu.beatmap', version: '^1', satisfied: status !== 'blocked' }],
    optional: [{ id: 'action:test.run', version: '^1', satisfied: true }],
  }));
  await page.route('**/api/tools', (route) => route.fulfill({ json: { tools } }));
  await page.reload();
  for (const view of tools) {
    const card = page.locator(`#tools-root > [data-tool-id="${view.id}"]`);
    await card.waitFor();
    check(await card.locator('.tool-card__status > span').nth(1).textContent() === labels[view.status], `${view.id}: expected ${labels[view.status]}`);
    check(await card.getAttribute('data-status') === view.status, `${view.id}: raw status changed`);
  }
  // B2: trust confirmation modal formats capabilities one per line.
  await page.locator('#tools-root > [data-tool-id="status-untrusted"] [data-tool-action="trust"]').click();
  const confirmText = await page.locator('#confirm-dialog .confirm-description').textContent();
  check(confirmText.includes('\n• Read data · vosu.osu.beatmap') && confirmText.includes('\n• Run action · test.run'),
    `trust modal must format capabilities one per line, got ${JSON.stringify(confirmText)}`);
  await page.locator('#confirm-dialog [value="cancel"]').click();
  await context.close();
}

// Previews: the Overlays page loads six live previews that each open a
// socket; none may count. The same overlay opened directly does.
{
  const { context, page } = await open('/', { height: 1400 });
  await page.waitForTimeout(2500);
  const status = () => page.evaluate(async () => (await (await fetch('/api/dashboard/status')).json()).connections ?? {});
  const previewFrames = await page.locator('.preview-stage iframe').count();
  const withPreviews = await status();
  report.previews.frames = previewFrames;
  report.previews.connectionsWithPreviews = withPreviews;
  check(previewFrames >= 6, `previews: expected 6 preview frames, found ${previewFrames}`);
  check(Object.keys(withPreviews).length === 0, `previews: dashboard previews were counted ${JSON.stringify(withPreviews)}`);
  const source = await context.newPage();
  await source.goto(`${OVERLAY}/overlay-0/`);
  await page.waitForTimeout(1500);
  const withSource = await status();
  report.previews.connectionsWithSource = withSource;
  check(withSource['overlay-0'] === 1, `previews: a directly opened overlay must count once ${JSON.stringify(withSource)}`);
  await page.screenshot({ path: `${evidence}/overlays-previews.png` });
  await context.close();
}

// Page heads: every page puts its title and search at the same place, and
// Settings starts its content as close under the head as the others.
for (const width of [1280, 1920]) {
  const heads = [];
  for (const path of ['/', '/available', '/tools', '/plugins', '/settings']) {
    const { context, page } = await open(path, { width });
    heads.push({ path, ...await page.evaluate(() => {
      const box = (selector) => document.querySelector(selector)?.getBoundingClientRect();
      const head = box('.page-head');
      return {
        titleTop: Math.round(box('#page-title').top * 100) / 100,
        searchTop: Math.round(box('.search-form').top * 100) / 100,
        headHeight: Math.round(head.height * 100) / 100,
        headBottom: Math.round(head.bottom * 100) / 100,
        gapBelow: Math.round((document.querySelector('.page-head').nextElementSibling.getBoundingClientRect().top - head.bottom) * 100) / 100,
        statusShown: Boolean(document.querySelector('.page-head .settings-status:not([hidden])')),
        networkHint: document.body.innerText.includes('Network changes need Apply'),
      };
    }) });
    await context.close();
  }
  report.heads.push({ width, heads });
  for (const key of ['titleTop', 'searchTop', 'headHeight', 'gapBelow']) {
    const values = heads.map((head) => head[key]);
    check(Math.max(...values) - Math.min(...values) <= TOLERANCE, `heads ${width}: ${key} differs ${JSON.stringify(values)}`);
  }
  const settings = heads.find((head) => head.path === '/settings');
  check(!settings.statusShown, `heads ${width}: the save state must be empty at rest`);
  check(!settings.networkHint, `heads ${width}: the network hint copy must be gone`);
}

// Save state lifecycle on Settings. Where the site header is pinned, the
// state stays in view (in the head row, or in the status strip once the head
// is scrolled away); at every width it never overlaps a control.
for (const [width, reducedMotion] of [[390, 'no-preference'], [1280, 'no-preference'], [1920, 'no-preference'], [1280, 'reduce']]) {
  const { context, page } = await open('/settings', { width, reducedMotion });
  const state = () => page.evaluate(() => {
    const status = document.querySelector('.settings-status');
    const box = status.getBoundingClientRect();
    const header = document.querySelector('.site-header');
    const pinnedHeader = getComputedStyle(header).position === 'sticky';
    const inPage = status.closest('.page-head') !== null;
    const inView = !status.hidden && box.bottom <= innerHeight && box.top >= 0
      && (inPage ? box.top >= header.getBoundingClientRect().bottom - 0.5 : true);
    // Page content scrolled under the pinned header is hidden by the header
    // itself, so only its part below the header counts. Containers of the
    // state (the main landmark, the strip) are not covered by it.
    const headerBottom = pinnedHeader ? header.getBoundingClientRect().bottom : -Infinity;
    const overlaps = status.hidden ? [] : [...document.querySelectorAll('a[href], button, input, select, textarea, summary, [tabindex], .status-cell')]
      .filter((element) => element !== status && !status.contains(element) && !element.contains(status) && element.getClientRects().length)
      .filter((element) => {
        const other = element.getBoundingClientRect();
        const top = header.contains(element) ? other.top : Math.max(other.top, headerBottom);
        return other.width > 0 && other.bottom - top > 0 && box.left < other.right - 0.5 && other.left < box.right - 0.5
          && box.top < other.bottom - 0.5 && top < box.bottom - 0.5;
      })
      .map((element) => element.dataset.id || element.className || element.tagName);
    return { shown: !status.hidden, text: status.textContent, fading: status.classList.contains('is-fading'), place: inPage ? 'head' : 'strip', pinnedHeader, inView, overlaps };
  });
  const debug = page.locator('[data-id="DEBUG_LOG"]');
  const steps = {};
  await debug.click();
  await page.waitForFunction(() => document.querySelector('.settings-status')?.textContent === 'Saved', null, { timeout: 5000 }).catch(() => {});
  steps.afterSave = await state();
  if (reducedMotion === 'no-preference') {
    await page.waitForTimeout(2150);
    steps.fading = await state();
  }
  await page.waitForTimeout(reducedMotion === 'reduce' ? 2300 : 600);
  steps.later = await state();
  await debug.click();
  await page.waitForTimeout(3000);
  const port = page.locator('[data-id="SERVER_PORT"]');
  const original = await port.inputValue();
  await port.fill('25999');
  // Scrolling to the field moves the state on the next intersection callback.
  await page.waitForTimeout(300);
  steps.networkEdited = await state();
  await page.screenshot({ path: `${evidence}/save-state-unsaved-${width}-${reducedMotion}.png` });
  await page.waitForTimeout(3000);
  steps.networkLater = await state();
  await port.fill(original);
  steps.networkRestored = await state();
  report.saveState.push({ width, reducedMotion, ...steps });
  const label = `save state (${width}, ${reducedMotion})`;
  check(steps.afterSave.shown && steps.afterSave.text === 'Saved', `${label}: "Saved" must show after a save ${JSON.stringify(steps.afterSave)}`);
  for (const [name, step] of Object.entries(steps)) {
    check(step.overlaps.length === 0, `${label}: ${name} overlaps ${JSON.stringify(step.overlaps)}`);
    if (step.shown && step.pinnedHeader) check(step.inView, `${label}: ${name} must be in view ${JSON.stringify(step)}`);
  }
  if (steps.fading) check(steps.fading.shown && steps.fading.fading, `${label}: "Saved" must fade after about 2 s ${JSON.stringify(steps.fading)}`);
  check(!steps.later.shown, `${label}: "Saved" must disappear ${JSON.stringify(steps.later)}`);
  check(steps.networkEdited.text === 'Unsaved changes' && steps.networkLater.shown, `${label}: an edited network field must keep "Unsaved changes" ${JSON.stringify(steps)}`);
  check(!steps.networkRestored.shown, `${label}: restoring the field must clear the state ${JSON.stringify(steps.networkRestored)}`);
  await context.close();
}

// Status strip (S0): core diagnostics joined by PID with API v1 session
// summaries read from the overlay origin. The real daemon answers first
// (no game: an empty list, read cross-origin without credentials); then
// scripted responses cover focus moving between two sessions, unknown
// fields, a failed summary read and a detach.
{
  const { context, page } = await open('/');
  const sessionReads = [];
  const sockets = [];
  page.on('websocket', (socket) => sockets.push(socket.url()));
  page.on('request', (request) => {
    if (request.url() === `${OVERLAY}/api/v1/sessions`) sessionReads.push(request.headers());
  });
  const real = await page.waitForResponse((response) => response.url() === `${OVERLAY}/api/v1/sessions`, { timeout: 6000 }).catch(() => null);
  check(real?.status() === 200, `status: the overlay-origin session read must succeed, got ${real?.status()}`);
  check(sessionReads.length > 0 && sessionReads.every((headers) => !('x-vosu-csrf' in headers) && !('cookie' in headers) && !('authorization' in headers)),
    `status: session reads must carry no CSRF, cookie or credential ${JSON.stringify(sessionReads)}`);
  const instance = (pid, client, poll, precise, version = '2026.1') => ({ pid, client, version, state: 'reading', pollIntervalMs: poll, precisePollIntervalMs: precise });
  const session = (pid, game, name, variant, focused, version = '2026.1') => ({ game, variant, name, version, pid, session: `s${pid}`, focused, plugin: { id: `vosu.${game}`, version: '2.0.0' } });
  let scene = {
    status: { available: true, connections: {}, instances: [instance(101, 'lazer', 150, 10), instance(202, 'other', 999, 77)] },
    sessions: { sessions: [session(202, 'rhythm', 'Rhythm', 'beta', false), session(101, 'osu', 'osu!', 'lazer', true)] },
  };
  await page.route(`${DASHBOARD}/api/dashboard/status`, (route) => route.fulfill({ json: scene.status }));
  await page.route(`${OVERLAY}/api/v1/sessions`, (route) => (scene.sessions === null
    ? route.fulfill({ status: 500, json: { error: { code: 'internal' } }, headers: { 'access-control-allow-origin': '*' } })
    : route.fulfill({ json: scene.sessions, headers: { 'access-control-allow-origin': '*' } })));
  const strip = () => page.evaluate(() => {
    const cell = (name) => document.querySelector(`[data-status-cell="${name}"]`);
    return {
      attachment: document.querySelector('#attachment-status').textContent,
      client: cell('client').hidden ? null : cell('client').querySelector('.status-value').textContent,
      poll: cell('poll').hidden ? null : cell('poll').querySelector('.status-value').textContent,
    };
  });
  const settle = async (predicate, label) => {
    const ok = await page.waitForFunction(predicate, null, { timeout: 6000 }).then(() => true, () => false);
    const value = await strip();
    report.status = [...(report.status ?? []), { label, ...value }];
    check(ok, `status: ${label} ${JSON.stringify(value)}`);
    return value;
  };
  await settle(() => document.querySelector('[data-status-cell="client"] .status-value').textContent.includes('PID 202'), 'two sessions');
  const both = await strip();
  check(both.client === 'osu! lazer 2026.1 · PID 101 (focused) | Rhythm beta 2026.1 · PID 202', `status: labels follow each PID ${JSON.stringify(both)}`);
  check(both.poll === '150 ms / precise 10 ms', `status: only the osu session's own interval shows ${JSON.stringify(both)}`);
  // Focus moves to a second osu session between reads: its own interval follows it.
  scene = { ...scene, status: { ...scene.status, instances: [instance(101, 'lazer', 150, 10), instance(202, 'stable', 333, 7)] },
    sessions: { sessions: [session(101, 'osu', 'osu!', 'lazer', false), session(202, 'osu', 'osu!', 'stable', true)] } };
  await settle(() => document.querySelector('[data-status-cell="poll"] .status-value').textContent.startsWith('333'), 'focus moved');
  // Unknown values are shown as unknown, never as zero or "null".
  scene = { status: { available: true, connections: {}, instances: [{ pid: 303, client: 'lazer', version: null, state: 'reading', pollIntervalMs: null, precisePollIntervalMs: null }] },
    sessions: { sessions: [{ ...session(303, 'osu', 'osu!', 'lazer', true), version: '' }] } };
  const unknown = await settle(() => document.querySelector('[data-status-cell="client"] .status-value').textContent.includes('PID 303'), 'unknown fields');
  check(unknown.client === 'osu! lazer version unknown · PID 303' && unknown.poll === null, `status: unknown fields ${JSON.stringify(unknown)}`);
  // A failed summary read keeps core's own text and invents no game.
  scene = { status: { available: true, connections: {}, instances: [instance(404, 'stable', 150, 10)] }, sessions: null };
  const failed = await settle(() => document.querySelector('[data-status-cell="client"] .status-value').textContent.includes('PID 404'), 'summaries unavailable');
  check(failed.client === 'stable 2026.1 · PID 404' && failed.poll === null, `status: failed summaries ${JSON.stringify(failed)}`);
  // Detach: nothing from the previous poll remains.
  scene = { status: { available: true, connections: {}, instances: [], capability_warning: 'Missing CAP_SYS_PTRACE permission.' }, sessions: { sessions: [] } };
  const detached = await settle(() => document.querySelector('[data-status-cell="client"]').hidden, 'detached');
  check(detached.client === null && detached.poll === null && detached.attachment.startsWith('Not detected'), `status: detach ${JSON.stringify(detached)}`);
  const capBanner = page.locator('#capability-warning');
  await capBanner.waitFor({ state: 'visible', timeout: 6000 }).catch(() => {});
  const capText = await capBanner.textContent();
  check(await capBanner.isVisible() && capText.includes('CAP_SYS_PTRACE') && capText.includes('vosu --setup'),
    `status: capability_warning must show actionable banner, got ${JSON.stringify(capText)}`);
  scene = { status: { available: true, connections: {}, instances: [] }, sessions: { sessions: [] } };
  const capCleared = await page.waitForFunction(() => document.querySelector('#capability-warning')?.hidden === true, null, { timeout: 6000 }).then(() => true, () => false);
  check(capCleared, 'status: clearing capability_warning must hide the banner');
  // M1: status values keep sentence case while status keys stay uppercase.
  const typography = await page.evaluate(() => ({
    key: getComputedStyle(document.querySelector('.status-cell:not([hidden]) .status-key:not(.status-key--name)') ?? document.querySelector('.status-key')).textTransform,
    value: getComputedStyle(document.querySelector('#attachment-status')).textTransform,
    copyTitle: document.querySelector('.counter-card__url')?.title ?? '',
  }));
  check(typography.value === 'none', `M1: status-value must not force uppercase, got ${JSON.stringify(typography)}`);
  check(typography.copyTitle.includes('Shift+Click to open in a new tab'), `M5: Copy URL title must hint Shift+Click, got ${JSON.stringify(typography.copyTitle)}`);
  check(sockets.length === 0, `status: the dashboard must open no state subscription ${JSON.stringify(sockets)}`);
  await context.close();
}

// A page whose routes are installed before its first request.
async function openRouted(path, routes) {
  const context = await browser.newContext({ viewport: { width: 1280, height: 900 } });
  watchBrowser(context, diagnostics);
  const page = await context.newPage();
  page.on('pageerror', (error) => failures.push(`${path}: page error ${error.message}`));
  for (const [url, handler] of routes) await page.route(url, handler);
  await page.goto(DASHBOARD + path, { waitUntil: 'domcontentloaded' });
  return { context, page };
}

// Update notice (D0): DashboardStatus.update fills the notice once per
// version. A minor update shows the plain copy; a major one shows the
// consent block, installs only after consent, and links its release notes
// only for an http(s) URL. "Later" hides that version across reloads.
{
  report.updateNotice = [];
  let update = { version: '9.1.0', major: false, release_url: null };
  const updates = [];
  const { context, page } = await openRouted('/', [
    [`${DASHBOARD}/api/dashboard/status`, (route) => route.fulfill({ json: { available: true, connections: {}, instances: [], update } })],
    [`${DASHBOARD}/api/runUpdates`, (route) => { updates.push(route.request().postData()); return route.fulfill({ json: { status: 'latest' } }); }],
  ]);
  const notice = (label) => page.evaluate(() => {
    const element = document.querySelector('#update-notice');
    const chip = document.querySelector('.status-update');
    return {
      hidden: element.hidden,
      version: element.dataset.version,
      major: element.dataset.major,
      copy: !element.querySelector(':scope > .update-notice__copy').hidden,
      majorBlock: !element.querySelector('.update-notice__major').hidden,
      versions: [...document.querySelectorAll('[data-role="new-version"]')].map((node) => node.textContent),
      href: element.querySelector('[data-role="release-url"]').getAttribute('href'),
      chip: chip.hidden ? null : chip.textContent.trim(),
    };
  }).then((value) => { report.updateNotice.push({ label, ...value }); return value; });
  const shown = (version) => page.waitForFunction((v) => document.querySelector('#update-notice')?.dataset.version === v, version, { timeout: 6000 })
    .then(() => true, () => false);

  check(await shown('9.1.0'), 'update: a minor notice must appear');
  const minor = await notice('minor');
  check(!minor.hidden && minor.copy && !minor.majorBlock && minor.major === 'false', `update: minor shows the plain copy ${JSON.stringify(minor)}`);
  check(minor.versions.every((value) => value === '9.1.0') && minor.chip === '9.1.0 available', `update: minor version text ${JSON.stringify(minor)}`);
  check(minor.href === null, `update: a minor notice links nowhere ${JSON.stringify(minor)}`);
  await page.locator('[data-action="dismiss-update"]').click();
  check(await page.locator('#update-notice').isHidden(), 'update: "Later" must hide the notice');
  await page.reload({ waitUntil: 'domcontentloaded' });
  check(await shown('9.1.0'), 'update: the reloaded page must read the notice again');
  const later = await notice('minor after Later and reload');
  check(later.hidden && later.chip === '9.1.0 available', `update: a dismissed version stays hidden, its chip stays ${JSON.stringify(later)}`);

  const release = 'https://github.com/18-lab-dev/vosu/releases/tag/v10.0.0';
  update = { version: '10.0.0', major: true, release_url: release };
  check(await shown('10.0.0'), 'update: a major notice must appear');
  const major = await notice('major');
  check(!major.hidden && !major.copy && major.majorBlock && major.major === 'true', `update: major shows the consent block ${JSON.stringify(major)}`);
  check(major.href === release, `update: major links its release notes ${JSON.stringify(major)}`);
  const link = page.locator('[data-role="release-url"]');
  check((await link.getAttribute('target')) === '_blank' && (await link.getAttribute('rel'))?.includes('noopener'), 'update: the release link must open apart, without an opener');
  const install = page.locator('#update-notice [data-action="app-update"]');
  await install.click();
  await page.waitForTimeout(400);
  check(updates.length === 0, `update: a major update must not start without consent ${JSON.stringify(updates)}`);

  // A later unsafe release URL removes the earlier safe link, and none of
  // these ever becomes a link.
  for (const [index, unsafe] of ['javascript:alert(1)', 'data:text/html,<b>x</b>', '//evil.example/notes', 'file:///etc/passwd', 42, null].entries()) {
    const version = `11.0.${index}`;
    update = { version, major: true, release_url: unsafe };
    check(await shown(version), `update: notice ${version} must appear`);
    const value = await notice(`unsafe ${JSON.stringify(unsafe)}`);
    check(value.majorBlock && value.href === null, `update: ${JSON.stringify(unsafe)} must not become a link ${JSON.stringify(value)}`);
  }
  // A hostile version string is text, never markup.
  const hostile = '12.0.0"><img src=x onerror="window.__vosuPwned=1"><script>window.__vosuPwned=2</script>';
  update = { version: hostile, major: true, release_url: release };
  check(await shown(hostile), 'update: a hostile version must still show as text');
  const escaped = await notice('hostile version');
  const injected = await page.evaluate(() => ({
    pwned: window.__vosuPwned ?? null,
    elements: document.querySelectorAll('#update-notice img, #update-notice script, .status-update img, .status-update script').length,
  }));
  check(escaped.versions.every((value) => value === hostile) && injected.pwned === null && injected.elements === 0,
    `update: the version must be inserted as text ${JSON.stringify({ escaped, injected })}`);
  check(await page.locator('[data-count="installed"]').first().textContent() === '6', 'update: the installed count must follow the overlay list');

  const requested = page.waitForRequest(`${DASHBOARD}/api/runUpdates`, { timeout: 6000 }).catch(() => null);
  await page.locator('[data-role="major-update-consent"]').check();
  await install.click();
  await requested;
  check(updates.length === 1 && JSON.parse(updates[0] ?? '{}').consent === true, `update: consent must send one consenting request ${JSON.stringify(updates)}`);
  await page.waitForFunction(() => document.querySelector('#toast .toast__message')?.textContent === 'vosu is already up to date.', null, { timeout: 4000 }).catch(() => {});
  check((await page.locator('#toast .toast__message').textContent()) === 'vosu is already up to date.',
    'update: latest status must notify user accurately');
  check(await page.locator('#update-notice').isHidden() && await page.locator('.status-update').isHidden(),
    'update: latest status must hide notice and chip');
  await page.screenshot({ path: `${evidence}/update-notice.png`, clip: { x: 0, y: 0, width: 1280, height: 260 } });
  await context.close();
}

// Audit A #1: noFiles warning and updated restart polling in dashboard-update.js.
{
  let mode = 'noFiles';
  let statusCalls = 0;
  const { context, page } = await openRouted('/', [
    [`${DASHBOARD}/api/dashboard/status`, (route) => {
      statusCalls += 1;
      if (mode === 'restarting' && statusCalls === 1) return route.abort('connectionrefused');
      return route.fulfill({ json: { available: true, connections: {}, instances: [], update: { version: '9.2.0', major: false, release_url: null } } });
    }],
    [`${DASHBOARD}/api/runUpdates`, (route) => route.fulfill({ json: { status: mode === 'noFiles' ? 'noFiles' : 'updated' } })],
  ]);
  await page.waitForFunction(() => document.querySelector('#update-notice')?.dataset.version === '9.2.0', null, { timeout: 6000 });
  await page.locator('#update-notice [data-action="app-update"]').click();
  const noFilesToast = await page.waitForFunction(
    () => document.querySelector('#toast .toast__message')?.textContent === 'No update package found for this platform.',
    null, { timeout: 5000 },
  ).then(() => true, () => false);
  check(noFilesToast && (await page.locator('#toast').getAttribute('data-tone')) === 'warn',
    'update: noFiles must show a warn toast');
  mode = 'restarting';
  statusCalls = 0;
  await page.locator('#update-notice [data-action="app-update"]').click();
  const restarting = await page.waitForFunction(
    () => document.querySelector('#toast .toast__message')?.textContent === 'Installing update and restarting vosu…',
    null, { timeout: 5000 },
  ).then(() => true, () => false);
  check(restarting, 'update: updated status must show restarting toast');
  const restarted = await page.waitForFunction(
    () => document.querySelector('#toast .toast__message')?.textContent === 'vosu has restarted.',
    null, { timeout: 8000 },
  ).then(() => true, () => false);
  check(restarted && (await page.locator('#toast .toast__action').textContent()) === 'Reload',
    'update: restart polling must notify and offer Reload once daemon responds');
  await context.close();
}

// Settings (D0): the shell carries no values; they arrive from core's
// SettingsView, fill every control without saving, and never include the
// dashboard switch. A failed read replaces the form with an alert.
{
  report.settings = {};
  const saves = [];
  const recordSaves = [`${DASHBOARD}/api/settingsSave`, (route) => { saves.push(route.request().postData()); return route.fulfill({ json: { status: 'updated' } }); }];
  const filled = (page) => page.waitForFunction(() => {
    const form = document.querySelector('#runtime-settings');
    return form && !form.inert && !form.hasAttribute('aria-busy');
  }, null, { timeout: 6000 }).then(() => true, () => false);
  const controls = (page) => page.evaluate(() => Object.fromEntries([...document.querySelectorAll('#runtime-settings [data-id]')]
    .map((control) => [control.dataset.id, control.type === 'checkbox' ? control.checked : control.value])));

  {
    const { context, page } = await openRouted('/settings', [recordSaves]);
    check(await filled(page), 'settings: the form must be filled and enabled');
    const view = await page.evaluate(async () => {
      const { csrf } = JSON.parse(document.querySelector('#vosu-context').textContent);
      return (await fetch('/api/settings', { headers: { Accept: 'application/json', 'X-Vosu-CSRF': csrf } })).json();
    });
    const shown = await controls(page);
    report.settings.filled = shown;
    check(Object.keys(view.values ?? {}).length === 11, `settings: SettingsView must carry 11 keys ${JSON.stringify(view)}`);
    for (const [key, value] of Object.entries(view.values ?? {})) {
      const expected = typeof value === 'boolean' ? value
        : key === 'ALLOWED_IPS' ? String(value).split(',').map((entry) => entry.trim()).filter(Boolean).join('\n')
          : String(value);
      check(shown[key] === expected, `settings: ${key} shows ${JSON.stringify(shown[key])}, view has ${JSON.stringify(value)}`);
    }
    check(shown.SERVER_PORT === '25150' && shown.DASHBOARD_PORT === '25151' && shown.ENABLE_AUTOUPDATE === false
      && shown.ALLOWED_IPS === '127.0.0.1\nlocalhost\nabsolute', `settings: values follow vosu.toml ${JSON.stringify(shown)}`);
    check(!('ENABLE_DASHBOARD' in shown) && !('ENABLE_DASHBOARD' in (view.values ?? {})), 'settings: the dashboard switch must have no control or value');
    for (const moved of ['CALCULATE_PP', 'POLL_RATE', 'PRECISE_DATA_POLL_RATE', 'SHOW_MP_COMMANDS', 'READ_MANIA_SCROLL_SPEED', 'STATIC_FOLDER_PATH']) {
      check(!(moved in shown) && !(moved in (view.values ?? {})), `settings: moved key ${moved} must not appear on Settings`);
    }
    await page.waitForTimeout(500);
    check(saves.length === 0, `settings: filling must save nothing ${JSON.stringify(saves)}`);
    await context.close();
  }
  {
    // A partial view leaves missing keys empty rather than inventing them;
    // externally managed updates lock the auto-update control.
    const { context, page } = await openRouted('/settings', [recordSaves, [`${DASHBOARD}/api/settings`, (route) => route.fulfill({
      json: { values: { ENABLE_AUTOUPDATE: true, DEBUG_LOG: true, SERVER_PORT: 25150 }, updates_externally_managed: true },
    })]]);
    check(await filled(page), 'settings: a partial view must still enable the form');
    const shown = await controls(page);
    const managed = await page.evaluate(() => ({
      disabled: document.querySelector('[data-id="ENABLE_AUTOUPDATE"]').disabled,
      description: document.querySelector('#setting-ENABLE_AUTOUPDATE-description')?.textContent,
    }));
    report.settings.partial = { shown, managed };
    check(shown.DEBUG_LOG === true && shown.SERVER_PORT === '25150' && shown.API_V1_SUBSCRIPTION_DEBOUNCE === '', `settings: a partial view fills only its keys ${JSON.stringify(shown)}`);
    check(managed.disabled && managed.description?.includes('managed by your Linux package manager'), `settings: managed updates lock the control ${JSON.stringify(managed)}`);
    await page.waitForTimeout(500);
    check(saves.length === 0, `settings: a partial fill must save nothing ${JSON.stringify(saves)}`);
    await context.close();
  }
  for (const [label, handler] of [
    ['500', (route) => route.fulfill({ status: 500, json: { error: 'settings store unavailable' } })],
    ['network', (route) => route.abort('connectionrefused')],
  ]) {
    const { context, page } = await openRouted('/settings', [recordSaves, [`${DASHBOARD}/api/settings`, handler]]);
    const alerted = await page.waitForFunction(() => [...document.querySelectorAll('[role="alert"] h2')]
      .some((heading) => heading.textContent === "Couldn't load settings"), null, { timeout: 6000 }).then(() => true, () => false);
    const failure = await page.evaluate(() => {
      const alert = [...document.querySelectorAll('.empty-state[role="alert"]')].find((element) => element.querySelector('h2')?.textContent === "Couldn't load settings");
      return {
        form: Boolean(document.querySelector('#runtime-settings')),
        sources: Boolean(document.querySelector('#catalog-sources')),
        pluginPointer: Boolean(document.querySelector('#plugin-settings')),
        message: alert?.querySelector('p')?.textContent ?? null,
        retry: alert?.querySelector('a')?.getAttribute('href') ?? null,
      };
    });
    report.settings[`failure ${label}`] = failure;
    check(alerted && !failure.form && failure.retry === '/settings', `settings (${label}): a failed read must replace the form with a retry alert ${JSON.stringify(failure)}`);
    check(failure.sources && failure.pluginPointer, `settings (${label}): Catalog sources and Plugin settings must survive /api/settings failure ${JSON.stringify(failure)}`);
    if (label === '500') check(failure.message === 'settings store unavailable', `settings: the alert names the error ${JSON.stringify(failure)}`);
    check(saves.length === 0, `settings (${label}): a failed read must save nothing ${JSON.stringify(saves)}`);
    if (label === '500') await page.screenshot({ path: `${evidence}/settings-load-failure.png` });
    await context.close();
  }
}

// UX audit checks: B3 attention badge/banner, B4 catalog in-process plugin
// names & has_settings gating, H1 searchable Plugin settings, H3a/H3b/H4/H5.
{
  // B3: post-install outcome includes "Review in Plugins" when approval_required.
  {
    const { context, page } = await openRouted('/tools', [
      [`${DASHBOARD}/api/catalog/entries`, (route) => route.fulfill({
        json: { fetched: true, entries: [{ kind: 'tool', id: 'demo.needs', name: 'Needs Approval Tool', version: '1.0.0', source: 'user/catalog', official: false, host_supported: true, target_supported: true }] },
      })],
      [`${DASHBOARD}/api/catalog/sources`, (route) => route.fulfill({ json: { sources: [{ source: 'user/catalog', enabled: true, official: false, trusted: false, status: 'ok', entries: 1 }] } })],
      [`${DASHBOARD}/api/catalog/install`, (route) => route.fulfill({
        json: { plan_id: 'plan-1', errors: [], adds: [{ id: 'demo.plugin', name: 'Demo Plugin', kind: 'plugin', version: '1.0.0', source: 'user/catalog', reason: 'dependency', native: true, runtime: 'process', trust: 'user', needs_approval: false }] },
      })],
      [`${DASHBOARD}/api/catalog/plans/plan-1/confirm`, (route) => route.fulfill({ json: { job_id: 'job-1' } })],
      [`${DASHBOARD}/api/catalog/jobs/job-1`, (route) => route.fulfill({ json: { status: 'completed', phase: 'done' } })],
      [`${DASHBOARD}/api/catalog/status`, (route) => route.fulfill({ json: { load_reports: [{ kind: 'plugin', id: 'demo.plugin', status: 'approval_required' }], pending_restart: [], restart_required: [], disabled: [] } })],
    ]);
    const entry = page.locator('.tools-catalog [data-catalog-entry="demo.needs"]');
    await entry.waitFor({ timeout: 6000 });
    await entry.getByRole('button', { name: /^Install/ }).click();
    const dialog = page.locator('dialog.catalog-plan[open]');
    await dialog.waitFor({ timeout: 6000 });
    check((await dialog.textContent()).includes('Demo Plugin'), 'H5: install plan must display human name alongside ID');
    await dialog.getByRole('button', { name: /^Install/ }).click();
    const reviewLink = dialog.locator('.catalog-outcome a[href="/plugins"]');
    await reviewLink.waitFor({ timeout: 6000 });
    check((await reviewLink.textContent()) === 'Review in Plugins', 'B3: approval_required install outcome must include Review in Plugins link');
    await dialog.getByRole('button', { name: 'Close', exact: true }).click();
    await context.close();
  }

  // B3: global plugin attention indicator & banner across tabs, clears when resolved.
  let pluginState = 'approval_required';
  const { context, page } = await openRouted('/', [
    [`${DASHBOARD}/api/plugins`, (route) => route.fulfill({ json: { plugins: [{ id: 'acme.wait', name: 'Wait Plugin', runtime: 'process', trust: 'user', state: pluginState }] } })],
    [`${DASHBOARD}/api/catalog/status`, (route) => route.fulfill({ json: { load_reports: [], pending_restart: [], restart_required: [], disabled: [] } })],
  ]);
  const badgeVisible = await page.waitForFunction(() => document.querySelector('[data-attention="plugins"]')?.textContent === '1', null, { timeout: 5000 }).then(() => true, () => false);
  check(badgeVisible && await page.locator('#plugin-attention a[href="/plugins"]').isVisible(),
    'B3: attention badge and global banner must show when a plugin requires approval');
  pluginState = 'running';
  await page.evaluate(() => window.dispatchEvent(new CustomEvent('vosu:catalog-changed')));
  const badgeCleared = await page.waitForFunction(() => document.querySelector('[data-attention="plugins"]')?.hidden === true
    && document.querySelector('#plugin-attention')?.hidden === true, null, { timeout: 5000 }).then(() => true, () => false);
  check(badgeCleared, 'B3: attention badge and banner must clear when plugins are healthy');
  await context.close();
}

{
  // B4 & H5: catalog in-process display names, has_settings gating, empty-state copy,
  // too_large Settings link, and 409 uninstall dependents list.
  const { context, page } = await openRouted('/plugins', [
    [`${DASHBOARD}/api/plugins`, (route) => route.fulfill({
      json: {
        plugins: [
          { id: 'vosu.osu', name: 'osu!', version: '2.0.0', runtime: 'in-process', trust: 'bundled', state: 'running', has_settings: true },
          { id: 'acme.alpha', name: 'Alpha Helper', version: '1.2.0', runtime: 'in-process', source: 'catalog', state: 'running', has_settings: true },
          { id: 'acme.beta', name: 'Beta Silent', version: '1.0.0', runtime: 'in-process', source: 'catalog', state: 'running', has_settings: false },
        ],
      },
    })],
    [`${DASHBOARD}/api/catalog/installed`, (route) => route.fulfill({
      json: {
        packages: [
          { kind: 'plugin', id: 'acme.alpha', version: '1.2.0', source: '18-lab-dev/vosu-plugins', official: true, installed_for: 'requested', runtime: 'in-process', approved: true },
          { kind: 'plugin', id: 'acme.beta', version: '1.0.0', source: '18-lab-dev/vosu-plugins', official: true, installed_for: 'requested', runtime: 'in-process', approved: true },
        ],
      },
    })],
    [`${DASHBOARD}/api/catalog/status`, (route) => route.fulfill({ json: { load_reports: [{ kind: 'plugin', id: 'acme.alpha', status: 'loaded' }, { kind: 'plugin', id: 'acme.beta', status: 'loaded' }], pending_restart: [], restart_required: [], disabled: [] } })],
    [`${DASHBOARD}/api/catalog/sources`, (route) => route.fulfill({ json: { sources: [{ source: '18-lab-dev/vosu-plugins', enabled: true, official: true, trusted: true, status: 'ok', entries: 1 }] } })],
    [`${DASHBOARD}/api/catalog/entries`, (route) => route.fulfill({
      json: {
        fetched: true,
        entries: [{ kind: 'plugin', id: 'acme.huge', name: 'Huge Plugin', version: '1.0.0', source: '18-lab-dev/vosu-plugins', official: true, runtime: 'process', host_supported: true, target_supported: true, too_large: true }],
      },
    })],
    [`${DASHBOARD}/api/catalog/uninstall/preview`, (route) => route.fulfill({
      status: 409,
      json: {
        error: 'acme.alpha is still required by demo.tool',
        detail: { dependents: [{ kind: 'tool', id: 'demo.tool', capability: 'field:acme.alpha', range: '^1' }] },
      },
    })],
  ]);
  const alphaRow = page.locator('[data-catalog-plugin="acme.alpha"]');
  const betaRow = page.locator('[data-catalog-plugin="acme.beta"]');
  await alphaRow.waitFor({ timeout: 6000 });
  check(await page.locator('[data-plugin-id="acme.alpha"]').count() === 1 && await page.locator('[data-plugin-id="acme.beta"]').count() === 1,
    'B4: catalog in-process plugins in /api/plugins must not double-render');
  check((await alphaRow.locator('.plugin-row__name').textContent()) === 'Alpha Helper'
    && (await alphaRow.locator('.plugin-row__id').textContent()) === 'acme.alpha',
    'B4: catalog plugin row must display human name with secondary monospaced ID');
  check(await alphaRow.locator('[data-plugin-action="settings"]').count() === 1
    && await betaRow.locator('[data-plugin-action="settings"]').count() === 0,
    'B4: Settings button must be gated on has_settings === true');
  check(await page.locator('[data-catalog-entry="acme.huge"] a[href="/settings"]').count() === 1,
    'H5: oversized catalog entry must link Settings to /settings');
  await rowAction(alphaRow, '[role="menuitem"][aria-label="Uninstall Alpha Helper"]');
  const depText = await page.locator('dialog.catalog-uninstall .catalog-dependents').textContent();
  check(depText.includes('demo.tool') && depText.includes('field:acme.alpha'),
    `H5: 409 uninstall must list structured dependents, got ${JSON.stringify(depText)}`);
  await page.locator('dialog.catalog-uninstall').getByRole('button', { name: 'Close' }).click();
  await context.close();
}

{
  // B4 empty-state copy when bundled plugins exist.
  const { context, page } = await openRouted('/plugins', [
    [`${DASHBOARD}/api/plugins`, (route) => route.fulfill({ json: { plugins: [{ id: 'vosu.osu', name: 'osu!', runtime: 'in-process', trust: 'bundled', state: 'running', has_settings: true }] } })],
    [`${DASHBOARD}/api/catalog/installed`, (route) => route.fulfill({ json: { packages: [] } })],
  ]);
  const emptyText = await page.waitForFunction(() => document.querySelector('section.plugins .tools-loading')?.textContent?.includes('No additional plugins installed.'), null, { timeout: 6000 }).then(() => true, () => false);
  check(emptyText, 'B4: empty state with bundled plugins must say "No additional plugins installed."');
  await context.close();
}

{
  // H3a: searching "invalid" on /tools must not match available catalog entries.
  const { context, page } = await openRouted('/tools', [
    [`${DASHBOARD}/api/catalog/entries`, (route) => route.fulfill({
      json: { fetched: true, entries: [{ kind: 'tool', id: 'demo.clean', name: 'Clean Tool', summary: 'Healthy web tool', version: '1.0.0', source: '18-lab-dev/vosu-tools', official: true, host_supported: true, target_supported: true }] },
    })],
    [`${DASHBOARD}/api/catalog/sources`, (route) => route.fulfill({ json: { sources: [{ source: '18-lab-dev/vosu-tools', enabled: true, official: true, trusted: true, status: 'ok', entries: 1 }] } })],
  ]);
  await page.locator('.tools-catalog [data-catalog-entry="demo.clean"]').waitFor({ timeout: 6000 });
  await page.locator('#counter-search').fill('invalid');
  check(await page.locator('.tools-catalog [data-catalog-entry="demo.clean"]').count() === 0,
    'H3a: searching "invalid" on /tools must not match valid catalog entries');
  await context.close();
}

{
  // H3b: Available decouples catalog-v2 overlays from community catalog failure
  // and keeps official cards above the community disclosure with accurate count.
  let releaseCommunity;
  const communityGate = new Promise((resolve) => { releaseCommunity = resolve; });
  const { context, page } = await openRouted('/available', [
    [`${DASHBOARD}/api/counters/search/?source=available`, async (route) => {
      await communityGate;
      return route.fulfill({ status: 502, body: 'community down' });
    }],
    [`${DASHBOARD}/api/catalog/entries`, (route) => route.fulfill({
      json: { fetched: true, entries: [{ kind: 'overlay', id: 'official.hud', name: 'Official HUD', version: '1.0.0', source: '18-lab-dev/vosu-overlays', official: true, host_supported: true, target_supported: true }] },
    })],
    [`${DASHBOARD}/api/catalog/sources`, (route) => route.fulfill({ json: { sources: [{ source: '18-lab-dev/vosu-overlays', enabled: true, official: true, trusted: true, status: 'ok', entries: 1 }] } })],
  ]);
  await page.locator('.catalog-card--source[data-source-overlay="official.hud"]').waitFor({ timeout: 6000 });
  // Typing and clearing search before community finishes must not duplicate .catalog-notice.
  await page.locator('#counter-search').fill('hud');
  await page.locator('#counter-search').fill('');
  check(await page.locator('.catalog-notice').count() === 1,
    'H3b: clearing search before community load finishes must not duplicate .catalog-notice');
  releaseCommunity();
  await page.locator('.catalog-unavailable').waitFor({ timeout: 6000 });
  const order = await page.evaluate(() => {
    const kids = [...document.querySelector('#counter-results').children];
    return {
      officialIdx: kids.findIndex((el) => el.matches('.catalog-card--source')),
      noticeIdx: kids.findIndex((el) => el.matches('.catalog-notice')),
      alertIdx: kids.findIndex((el) => el.matches('.catalog-unavailable')),
      notices: document.querySelectorAll('.catalog-notice').length,
      count: document.querySelector('[data-count="available"]')?.textContent?.trim(),
    };
  });
  check(order.officialIdx === 0 && order.noticeIdx > order.officialIdx && order.alertIdx > order.noticeIdx && order.notices === 1,
    `H3b: official overlays must sit above .catalog-notice and community alert below it ${JSON.stringify(order)}`);
  check(order.count === '1', `H3b: available count must equal official count without double-counting, got ${JSON.stringify(order)}`);
  await context.close();
}

{
  // H1 & H4: searchable Plugin settings pointer; Catalog sources Save disabled
  // when clean, dirty hint on edit, Enter saves, pending_restart toast persists.
  let savedPayloads = [];
  const { context, page } = await openRouted('/settings', [
    [`${DASHBOARD}/api/catalog/sources`, (route) => {
      if (route.request().method() === 'POST') {
        savedPayloads.push(route.request().postData());
        return route.fulfill({ json: { sources: [], revocation: { pending_restart: ['acme.echo'], approvals_cleared: [] } } });
      }
      return route.fulfill({
        json: {
          sources: [
            { source: 'https://example.invalid/catalog-v2.json', enabled: true, official: false, trusted: false, private_network: false, has_credential: false, form: 'static', status: 'ok', entries: 0, order: 0 },
          ],
        },
      });
    }],
  ]);
  await page.locator('#catalog-sources .catalog-source-row').first().waitFor({ timeout: 6000 });
  // H1: search finds Plugin settings for osu! / poll rate / vosulay.
  await page.locator('#counter-search').fill('poll rate');
  check(await page.locator('#plugin-settings').isVisible(), 'H1: searching "poll rate" must match Plugin settings');
  await page.locator('#counter-search').fill('vosulay');
  check(await page.locator('#plugin-settings').isVisible(), 'H1: searching "vosulay" must match Plugin settings');
  await page.locator('#counter-search').fill('');
  // H4: Save disabled when clean; editing enables Save, shows dirty hint, Enter submits.
  const saveBtn = page.locator('#catalog-sources').getByRole('button', { name: 'Save', exact: true });
  check(await saveBtn.isDisabled(), 'H4: Catalog sources Save button must start disabled when clean');
  const sourceRow = page.locator('#catalog-sources .catalog-source-row').first();
  const sourceInput = sourceRow.locator('input[type="text"]');
  const trustSwitch = sourceRow.getByRole('switch', { name: 'Trust https://example.invalid/catalog-v2.json' });
  const credBtn = sourceRow.getByRole('button', { name: 'Credential for https://example.invalid/catalog-v2.json' });
  await sourceInput.fill('https://example.invalid/next-catalog-v2.json');
  check(!await saveBtn.isDisabled(), 'H4: Catalog sources Save button must enable when dirty');
  check(await trustSwitch.isDisabled() && await credBtn.isDisabled(),
    'H4: row trust and credential controls must disable while dirty');
  check(await page.locator('#catalog-sources .catalog-sources__dirty-hint').isVisible(),
    'H4: dirty hint must explain why row trust/credential controls are disabled');
  // Reverting an edit back to the saved source must re-enable row controls.
  await sourceInput.fill('https://example.invalid/catalog-v2.json');
  check(await saveBtn.isDisabled() && !await trustSwitch.isDisabled() && !await credBtn.isDisabled(),
    'H4: reverting a source edit must disable Save and re-enable trust and credential controls');
  await sourceInput.fill('https://example.invalid/next-catalog-v2.json');
  await sourceInput.press('Enter');
  const persisted = await page.waitForFunction(
    () => document.querySelector('#toast .toast__message')?.textContent?.includes('restart vosu'),
    null, { timeout: 6000 },
  ).then(() => true, () => false);
  check(persisted && savedPayloads.length === 1 && (await page.locator('#toast').getAttribute('data-tone')) === 'info',
    'H4: Enter in source input must save and keep pending_restart toast persistent with info tone');
  await page.waitForTimeout(3600);
  check(await page.locator('#toast').isVisible(), 'H4: pending_restart toast on Save must not auto-dismiss after 3.2s');
  await context.close();
}

await runUxR2Checks({ browser, watchBrowser, diagnostics, failures, check, report, DASHBOARD });
await runScaleChecks({ browser, watchBrowser, diagnostics, failures, check, report, DASHBOARD });
await runImportChecks({ browser, watchBrowser, diagnostics, failures, check, report, DASHBOARD, importFixtures });

await browser.close();
report.failures = failures;
fs.writeFileSync(`${evidence}/dashboard.json`, `${JSON.stringify(report, null, 2)}\n`);
if (failures.length) {
  console.error(failures.join('\n'));
  process.exit(1);
}
browserReceipt('dashboard_browser.mjs', Object.keys(report).length - 1, diagnostics);
