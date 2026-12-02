// Screenshots of a heavy dashboard for tests/dashboard_scale_seed.py:
//   node tests/dashboard_scale_screens.mjs <playwright index.mjs> <out dir> <dashboard origin>
// Every page at 1280x800 and 1920x1080 in both themes (viewport, plus a full
// page at 1280 dark), then the dialogs. States a local daemon cannot reach are
// added to the real responses: a supervised in-process runtime in backoff and
// one failed, migration intents and the memory-permission warning.
import fs from 'node:fs';
import { pathToFileURL } from 'node:url';

const [modulePath, out, DASHBOARD] = process.argv.slice(2);
if (!modulePath || !out || !DASHBOARD) throw new Error('Usage: node dashboard_scale_screens.mjs <playwright index.mjs> <out dir> <dashboard origin>');
const { chromium } = await import(pathToFileURL(modulePath).href);
fs.mkdirSync(out, { recursive: true });
const browser = await chromium.launch({ headless: true, executablePath: process.env.VOSU_CHROMIUM || undefined });
const PAGES = [['overlays', '/'], ['tools', '/tools'], ['plugins', '/plugins'], ['available', '/available'], ['settings', '/settings']];
const SIZES = [[1280, 800], [1920, 1080]];
const errors = [];
const shots = [];

const RUNTIME_PLUGINS = [
  {
    id: 'vosu.vosulay', name: 'vosulay overlay runtime', version: '1.5.3', runtime: 'in-process', trust: 'user', source: 'catalog',
    provenance: { kind: 'installed' }, state: 'running', runtime_state: 'backoff', has_settings: true,
    runtime_failure: { code: 'exited', message: 'vosulay exited with status 1: CEF could not create its GPU process' },
  },
  {
    id: 'acme.capture', name: 'Capture card bridge', version: '0.4.0', runtime: 'in-process', trust: 'development',
    provenance: { kind: 'development', path: '/home/user/dev/capture-bridge' }, state: 'running', runtime_state: 'failed', has_settings: false,
    runtime_failure: { code: 'exited', message: 'capture device /dev/video2 is busy' },
  },
];
const MIGRATION = {
  migrated_sources: 2,
  disabled_legacy_tools: ['practice', 'skin-studio'],
  pending_replacements: [],
  intents: [
    { intent_id: 'm-1', legacy_id: 'map-analysis', official_source: '18-lab-dev/vosu-tools', kind: 'official_tool_replacement', target_id: 'map-analysis', status: { state: 'resolved' } },
    { intent_id: 'm-2', legacy_id: 'downloader', official_source: '18-lab-dev/vosu-tools', kind: 'af2_cross_kind_transfer', status: { state: 'collision', path_hint: 'plugins/vosu.tools.downloader' } },
    { intent_id: 'm-3', legacy_id: 'skin-studio', official_source: '18-lab-dev/vosu-tools', kind: 'official_tool_replacement', status: { state: 'pending' } },
  ],
};

async function augment(page) {
  await page.route(`${DASHBOARD}/api/plugins`, async (route) => {
    const response = await route.fetch();
    const json = await response.json();
    json.plugins = [...json.plugins.filter((plugin) => plugin.id !== 'vosu.vosulay'), ...RUNTIME_PLUGINS];
    return route.fulfill({ response, json });
  });
  await page.route(`${DASHBOARD}/api/dashboard/status`, async (route) => {
    const response = await route.fetch();
    const json = await response.json();
    return route.fulfill({ response, json: { ...json, migration_summary: MIGRATION, capability_warning: 'Missing CAP_SYS_PTRACE permission; vosu cannot read osu! memory.' } });
  });
}

async function open(path, { theme, width, height }) {
  const context = await browser.newContext({
    viewport: { width, height },
    storageState: { cookies: [], origins: [{ origin: DASHBOARD, localStorage: [{ name: 'vosu.theme.v1', value: theme }] }] },
  });
  const page = await context.newPage();
  page.on('pageerror', (error) => errors.push(`${path}: ${error.message}`));
  await augment(page);
  await page.goto(DASHBOARD + path, { waitUntil: 'networkidle' });
  await page.waitForTimeout(1500);
  return { context, page };
}

async function shot(page, name, options = {}) {
  const path = `${out}/${name}.png`;
  await page.screenshot({ path, ...options });
  shots.push(path);
}

// Clicks a control by accessible name, opening the row's overflow menu
// first when the control lives there.
async function action(page, row, name) {
  const direct = row.getByRole('button', { name, exact: true });
  if (await direct.isVisible().catch(() => false)) return direct.click();
  await row.locator('[aria-haspopup="menu"]').first().click();
  await page.getByRole('menuitem', { name, exact: true }).click();
}

for (const theme of ['dark', 'light']) {
  for (const [width, height] of SIZES) {
    for (const [name, path] of PAGES) {
      const { context, page } = await open(path, { theme, width, height });
      await shot(page, `${name}-${theme}-${width}x${height}`);
      if (width === 1280 && theme === 'dark') await shot(page, `${name}-${theme}-${width}-full`, { fullPage: true });
      await context.close();
    }
  }
}

for (const theme of ['dark', 'light']) {
  const size = { theme, width: 1280, height: 800 };
  {
    const { context, page } = await open('/tools', size);
    const entry = page.locator('[data-catalog-entry="catalog-timing"]');
    await entry.scrollIntoViewIfNeeded();
    await entry.getByRole('button', { name: /^Install/ }).click();
    await page.locator('dialog.catalog-plan[open]').waitFor({ timeout: 10000 });
    await page.waitForTimeout(400);
    await shot(page, `dialog-install-plan-${theme}`);
    await context.close();
  }
  {
    const { context, page } = await open('/plugins', size);
    const row = page.locator('[data-plugin-id="local.replay"]');
    await row.scrollIntoViewIfNeeded();
    await action(page, row, 'Review and approve Replay uploader');
    await page.locator('dialog.plugin-approval[open]').waitFor();
    await shot(page, `dialog-approval-${theme}`);
    await context.close();
  }
  {
    const { context, page } = await open('/plugins', size);
    const row = page.locator('[data-plugin-id="local.discord"]');
    await row.scrollIntoViewIfNeeded();
    await action(page, row, 'Logs for Discord presence');
    await page.locator('dialog.plugin-logs[open]').waitFor();
    await page.waitForTimeout(400);
    await shot(page, `dialog-logs-${theme}`);
    await context.close();
  }
  {
    const { context, page } = await open('/tools', size);
    await page.route(`${DASHBOARD}/api/tools/import?*`, (route) => route.fulfill({
      status: 409, json: { error: 'A local tool named drop-mapset-tagger already exists', code: 'package_exists' },
    }));
    await page.locator('input[type="file"][accept*=".zip"]').first()
      .setInputFiles({ name: 'mapset-tagger.zip', mimeType: 'application/zip', buffer: Buffer.from('zip') });
    await page.locator('#confirm-dialog[open]').waitFor();
    await shot(page, `dialog-import-replace-${theme}`);
    await context.close();
  }
  {
    const { context, page } = await open('/', size);
    const install = page.locator('[data-action="install-migration-intent"]').first();
    if (!await install.isVisible().catch(() => false)) {
      await page.locator('[data-attention-toggle]').first().click().catch(() => {});
    }
    await shot(page, `attention-${theme}`, { clip: { x: 0, y: 0, width: 1280, height: 520 } });
    await context.close();
  }
}

await browser.close();
fs.writeFileSync(`${out}/screens.json`, `${JSON.stringify({ shots, errors }, null, 2)}\n`);
console.log(shots.join('\n'));
if (errors.length) {
  console.error(errors.join('\n'));
  process.exit(1);
}
