// A tool with native code is one thing on the dashboard (invoked from
// tests/dashboard_browser.mjs; docs/v2/tool-backends.md "Dashboard API").
// The management routes are mocked (dashboard_tool_backend_fixture.mjs), so
// every backend state shows without running native code:
// - one card per tool, with its state and at most one fix;
// - one approval, one data-owner question, one settings dialog, one plan;
// - local builds, uninstall and leftovers of tools;
// - both themes, a narrow window and the keyboard alone.
import { rowAction } from './dashboard_ux_r2_browser.mjs';
import { FakeVosu, MOVE_FAILED, SECRET, SOURCE, question } from './dashboard_tool_backend_fixture.mjs';

const THEMES = ['dark', 'light'];
// Card label and primary action per state.
const CARDS = {
  ready: ['Ready', 'Open'],
  recovered: ['Ready', 'Open'],
  approval: ['Needs approval', 'Review…'],
  'dev-folder': ['Needs approval', 'Review…'],
  'data-owner': ['Needs a decision', 'Choose…'],
  starting: ['Starting', null],
  restarting: ['Restarting', 'Restart now'],
  crashed: ['Crashed', 'Restart'],
  slow: ['Stopped', 'Restart'],
  changed: ['Files changed', 'Reinstall…'],
  'changed-local': ['Files changed', 'Restart'],
  unreadable: ['Files unreadable', 'Reinstall…'],
  waiting: ['Blocked', 'Review in Plugins'],
  moving: ['Moving data', null],
  'not-moved': ['Data not moved', null],
  replacing: ['Updating', null],
  disabled: ['Disabled', 'Enable'],
  'disabled-unapproved': ['Disabled', 'Enable'],
  'local-build': ['Ready', 'Open'],
  official: ['Ready', 'Open'],
  'web-ready': ['Ready', 'Open'],
  'web-untrusted': ['Untrusted', 'Trust…'],
};

export async function runToolBackendChecks({ browser, watchBrowser, diagnostics, failures, check, report, DASHBOARD, evidence }) {
  const shots = [];
  async function open(path = '/tools', { theme = 'dark', width = 1440, height = 1000, prepare = () => {} } = {}) {
    const context = await browser.newContext({
      viewport: { width, height },
      storageState: { cookies: [], origins: [{ origin: DASHBOARD, localStorage: [{ name: 'vosu.theme.v1', value: theme }] }] },
    });
    watchBrowser(context, diagnostics);
    const vosu = new FakeVosu();
    prepare(vosu);
    await vosu.install(context, DASHBOARD);
    const page = await context.newPage();
    page.on('pageerror', (error) => failures.push(`tool backends ${path}: page error ${error.message}`));
    await page.goto(DASHBOARD + path, { waitUntil: 'domcontentloaded' });
    if (path.startsWith('/tools')) await page.locator('#tools-root > [data-tool-id="ready"]').waitFor({ timeout: 8000 });
    // Menus offer more once the installed records are read.
    if (path.startsWith('/tools')) await page.locator('.catalog-installed [data-installed="ready"]').waitFor({ state: 'attached', timeout: 8000 });
    const card = (id) => page.locator(`#tools-root > [data-tool-id="${id}"]`);
    const shot = async (name, target = page, options = {}) => {
      const file = `${evidence}/tool-backend-${name}-${theme}${width < 700 ? '-narrow' : ''}.png`;
      await target.screenshot({ path: file, ...options });
      shots.push(file);
    };
    const writes = (suffix) => vosu.writes.filter((entry) => entry.path.endsWith(suffix));
    const toast = (text) => page.locator('#toast .toast__message').filter({ hasText: text }).waitFor({ timeout: 5000 })
      .catch(() => check(false, `tool backends: no message "${text}"`));
    const settled = (id, label) => card(id).locator('.tool-card__status > span').nth(1).filter({ hasText: label }).waitFor({ timeout: 5000 })
      .catch(() => check(false, `tool backends: ${id} did not become ${label}`));
    return { context, page, vosu, card, shot, writes, toast, settled };
  }
  const dialogOf = async (page, name) => {
    const dialog = page.getByRole('dialog', { name, exact: true });
    await dialog.waitFor({ timeout: 5000 });
    return dialog;
  };
  const press = (scope, name) => scope.getByRole('button', { name, exact: true }).click({ timeout: 5000 });
  // A dialog fits the window and nothing in it is cut off sideways.
  const fits = async (dialog, name) => {
    const wide = await dialog.evaluate((element) => {
      const body = element.querySelector('.dialog-body') ?? element;
      return element.getBoundingClientRect().right > window.innerWidth + 1 || body.scrollWidth > body.clientWidth + 1;
    });
    check(!wide, `tool backends: ${name} overflows sideways`);
  };

  // 1. One card per tool, in every state, in both themes and layouts.
  for (const theme of THEMES) {
    for (const width of [1440, 390]) {
      const { context, page, card, shot } = await open('/tools', { theme, width });
      for (const [id, [label, action]] of Object.entries(CARDS)) {
        const at = `tool backends ${theme} ${width}: ${id}`;
        check(await card(id).count() === 1, `${at} must be exactly one card`);
        check(await card(id).locator('.tool-card__status > span').nth(1).textContent() === label, `${at} must show ${label}`);
        const actions = await card(id).locator('.tool-card__actions > .button').allTextContents();
        check(JSON.stringify(actions) === JSON.stringify(action ? [action] : []), `${at} must offer ${action}, got ${actions}`);
        const text = await card(id).evaluate((element) => {
          const copy = element.cloneNode(true);
          copy.querySelectorAll('[popover], a[href="/plugins"], .package-dependencies').forEach((node) => node.remove());
          return copy.textContent;
        });
        check(!/plugin|backend/i.test(text), `${at} names its own part: ${text}`);
        check(id === 'ready' || id === 'recovered' ? !/crash|exited/i.test(text) : true, `${at} shows a problem that is over`);
      }
      check(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), `tool backends ${theme} ${width}: the page scrolls sideways`);
      const strip = await page.locator('#tool-attention').textContent();
      for (const part of ['6 stopped or crashed', '2 waiting for approval', '1 waiting for a decision about stored data', '1 without its data from version 1', '1 waiting for trust']) {
        check(strip.includes(part), `tool backends: the attention strip lacks "${part}": ${strip}`);
      }
      // A failed move says what to do, and plugins have nothing to do with it.
      check((await card('not-moved').textContent()).includes(MOVE_FAILED), 'tool backends: a failed move does not say what to do');
      check(await card('not-moved').locator('a[href="/plugins"], [data-tool-action="review-plugins"]').count() === 0, 'tool backends: a failed move sends the user to Plugins');
      await shot('cards', page, { fullPage: true });
      if (width > 700) {
        await page.locator('.list-view [data-view="grid"]').click();
        await shot('cards-grid', page, { fullPage: true });
      }
      await context.close();
    }
  }

  // 2. The one approval: page, native code, page actions; asked again when
  // the files changed meanwhile, and the card continues at Open.
  for (const [theme, width] of [['dark', 1440], ['light', 1440], ['light', 390]]) {
    const { context, page, vosu, card, shot, writes, settled } = await open('/tools', { theme, width });
    await card('approval').getByRole('button', { name: 'Review and approve Skin studio' }).click();
    let dialog = await dialogOf(page, 'Approve Skin studio?');
    const text = await dialog.textContent();
    for (const fact of ['What its page may do in your browser', 'Read data · vosu.skin', 'What its native code may do on this computer', 'read and change your files', 'where osu! and its files are installed',
      'Read data · vosu.tools.lazer-library if available', 'On Linux, this tool can create user namespaces', 'Export a skin', SOURCE, 'later versions of it can use the same actions']) {
      check(text.includes(fact), `tool backends: the approval lacks "${fact}"`);
    }
    check(!/plugin/i.test(text), 'tool backends: the approval calls the tool\'s part a plugin');
    await fits(dialog, 'the approval');
    await shot('approval', dialog);
    if (width < 700) {
      await dialog.locator('.dialog-body').evaluate((element) => element.scrollTo(0, element.scrollHeight));
      await shot('approval-end', dialog);
    }
    await press(dialog, 'Cancel');
    check(writes('/approval').length === 0, 'tool backends: cancelling an approval sent something');
    vosu.refuse['/api/tools/approval/backend/approval'] = {
      status: 409, body: { code: 'approval_stale', error: 'the files changed' },
      before: () => { vosu.view('approval').backend.approval.backend_sha256 = 'c'.repeat(64); },
    };
    await card('approval').getByRole('button', { name: 'Review and approve Skin studio' }).click();
    dialog = await dialogOf(page, 'Approve Skin studio?');
    await press(dialog, 'Approve and start Skin studio');
    await dialog.getByRole('alert').filter({ hasText: 'The files changed while you were looking' }).waitFor({ timeout: 5000 });
    await press(dialog, 'Approve and start Skin studio');
    await settled('approval', 'Ready');
    const [, sent] = writes('/approval');
    check(sent?.body.backend_sha256 === 'c'.repeat(64) && !('trust_folder' in sent.body) && sent.csrf !== '', `tool backends: wrong approval ${JSON.stringify(sent)}`);
    check(await page.evaluate(() => document.activeElement?.dataset.toolAction) === 'launch', 'tool backends: focus must continue at Open after an approval');
    await context.close();
  }
  {
    const { context, page, card, shot, writes, settled } = await open();
    await card('dev-folder').getByRole('button', { name: 'Review and approve Dev meter' }).click();
    const dialog = await dialogOf(page, 'Approve Dev meter?');
    const folder = dialog.getByRole('checkbox', { name: 'Also allow later builds from this folder' });
    check(!await folder.isChecked(), 'tool backends: trusting a folder must not be preselected');
    await folder.check();
    check((await dialog.textContent()).includes('and later builds of it from the same folder'), 'tool backends: the approval does not follow the folder choice');
    await shot('approval-folder', dialog);
    await press(dialog, 'Approve and start Dev meter');
    await settled('dev-folder', 'Ready');
    check(writes('/approval')[0]?.body.trust_folder === '/home/me/src/dev-meter', 'tool backends: the folder grant was not sent');
    // Revoking stops it and asks for the same review again.
    await rowAction(card('dev-folder'), '[data-tool-action="backend-revoke"]');
    await page.locator('#confirm-dialog [value="confirm"]').click();
    await settled('dev-folder', 'Needs approval');
    check(writes('/approval').at(-1).method === 'DELETE', 'tool backends: Revoke did not delete the approval');
    await context.close();
  }

  // 3. The data-owner question: plain words, nothing preselected, the exact
  // question sent back; asked again when it changed.
  for (const [theme, width] of [['dark', 1440], ['light', 1440], ['dark', 390]]) {
    const { context, page, vosu, card, shot, writes, settled } = await open('/tools', { theme, width });
    const opener = card('data-owner').getByRole('button', { name: 'Choose what happens to the data of Map notes' });
    await opener.click();
    let dialog = await dialogOf(page, 'Stored data of Map notes');
    const text = await dialog.textContent();
    for (const fact of ['18-lab-dev/vosu-tools', SOURCE, 'tool-data/data-owner', '127 MB', '3 saved settings, which may include passwords or API keys', 'It can then read all of this, including any passwords and API keys', 'This cannot be undone', 'If you cancel, the data stays as it is']) {
      check(text.includes(fact), `tool backends: the data question lacks "${fact}"`);
    }
    check(await dialog.locator('input[type="radio"]:checked').count() === 0, 'tool backends: an answer about data is preselected');
    check(await dialog.getByRole('button', { name: 'Continue', exact: true }).isDisabled(), 'tool backends: the data question can be confirmed without an answer');
    await fits(dialog, 'the data question');
    await shot('data', dialog);
    await dialog.getByRole('radio', { name: 'Delete it' }).check();
    await shot('data-delete', dialog);
    await dialog.getByRole('button', { name: 'Delete the data', exact: true }).waitFor();
    vosu.refuse['/api/tools/data-owner/backend/data'] = {
      status: 409, body: { code: 'data_owner_changed', error: 'the question changed' },
      before: () => { vosu.view('data-owner').backend.data_owner = { ...question, settings: 4 }; },
    };
    await press(dialog, 'Delete the data');
    dialog = await dialogOf(page, 'Stored data of Map notes');
    await dialog.getByRole('alert').waitFor({ timeout: 5000 });
    check((await dialog.textContent()).includes('4 saved settings') && await dialog.locator('input:checked').count() === 0, 'tool backends: a changed question must be asked afresh');
    await dialog.getByRole('radio', { name: `Let the version from ${SOURCE} use it` }).check();
    await press(dialog, 'Use the data');
    await settled('data-owner', 'Ready');
    const sent = writes('/backend/data').at(-1).body;
    check(JSON.stringify(sent) === JSON.stringify({ choice: 'hand_over', from: question.from, to: question.to }), `tool backends: wrong data answer ${JSON.stringify(sent)}`);
    await context.close();
  }

  // 4. Restart, logs and Details.
  for (const theme of THEMES) {
    const { context, page, vosu, card, shot, writes, settled, toast } = await open('/tools', { theme });
    await card('crashed').getByRole('button', { name: 'Restart Server pp' }).click();
    await settled('crashed', 'Ready');
    check(writes('/crashed/backend/restart')[0]?.body.generation === 4, 'tool backends: Restart must name the generation it showed');
    vosu.refuse['/api/tools/slow/backend/restart'] = { status: 409, body: { code: 'busy', error: 'another start is running' } };
    await card('slow').getByRole('button', { name: 'Restart Slow starter' }).click();
    await toast('Could not restart Slow starter: another start is running');
    await rowAction(card('recovered'), '[data-tool-action="backend-logs"]');
    const logs = await dialogOf(page, 'Practice · Logs');
    await logs.locator('.logs-dialog__output').filter({ hasText: 'could not reach the mirror' }).waitFor({ timeout: 5000 });
    await shot('logs', logs);
    await page.keyboard.press('Escape');
    await card('recovered').getByRole('button', { name: 'Details for Practice', exact: true }).click();
    const drawer = await dialogOf(page, 'Practice');
    const section = await drawer.locator('[data-section="backend"]').textContent();
    for (const fact of ['Running', 'Last problem', 'The process ended with signal 11', 'Approved by you', 'Run action · vosu.osu.beatmap.import', 'Queue downloads']) {
      check(section.includes(fact), `tool backends: Details lacks "${fact}": ${section}`);
    }
    await shot('details');
    await page.keyboard.press('Escape');
    await card('web-ready').getByRole('button', { name: 'Details for Star chart', exact: true }).click();
    check(await page.locator('dialog.tool-details [data-section="backend"]').count() === 0, 'tool backends: a web-only tool has no Backend section');
    await context.close();
  }

  // 5. One settings dialog for both halves. A saved secret is never shown,
  // and only the half that changed is saved.
  for (const [theme, width] of [['dark', 1440], ['light', 1440], ['light', 390]]) {
    const { context, page, vosu, card, shot, writes, toast } = await open('/tools', { theme, width });
    const openSettings = async (id) => {
      await rowAction(card(id), '[data-tool-action="settings"]');
      const dialog = page.locator('#dashboard-dialog');
      await dialog.getByRole('switch', { name: 'Compact list' }).waitFor({ timeout: 5000 });
      return dialog;
    };
    let dialog = await openSettings('ready');
    const token = dialog.getByLabel('API token', { exact: true });
    check(await token.inputValue() === '' && (await dialog.locator('[data-setting-id="token"]').textContent()).includes('Saved, and never shown'), 'tool backends: a saved secret must be marked saved and stay blank');
    check((await dialog.locator('[data-setting-id="proxy"]').textContent()).includes('Nothing saved.'), 'tool backends: an empty secret must say so');
    check((await dialog.textContent()).includes('Only Beatmap downloader can read these'), 'tool backends: private settings are not marked');
    await fits(dialog, 'the settings');
    await shot('settings', dialog);
    await dialog.getByLabel('Mirror', { exact: true }).selectOption('backup');
    await press(dialog, 'Save');
    await toast('Saved Beatmap downloader settings.');
    check(writes('/settings').length === 0 && JSON.stringify(writes('/settings/backend')[0]?.body)
      === JSON.stringify([{ uniqueID: 'mirror', value: 'backup' }, { uniqueID: 'token', value: '' }, { uniqueID: 'proxy', value: '' }]),
      `tool backends: only the changed half may be saved: ${JSON.stringify(vosu.writes)}`);
    // The page's half is saved, then the native half is refused.
    dialog = await openSettings('ready');
    await dialog.getByRole('switch', { name: 'Compact list' }).click();
    await token.fill(SECRET);
    vosu.refuse['/api/tools/ready/settings/backend'] = { status: 400, body: { code: 'invalid_settings', error: 'the token is too short' } };
    await press(dialog, 'Save');
    await toast('Only some tool settings were saved: the token is too short');
    check(writes('/ready/settings').length === 1, 'tool backends: the page\'s half was not saved');
    check(await token.inputValue() === '' && !(await page.content()).includes(SECRET), 'tool backends: a refused secret stays on the page');
    await page.keyboard.press('Escape');
    if (await dialog.isVisible()) await press(dialog, 'Discard');
    // Another version's settings are neither shown nor editable.
    dialog = await openSettings('data-owner');
    check(await dialog.getByLabel('API token', { exact: true }).count() === 0
      && (await dialog.textContent()).includes('Another version of Map notes saved private settings'), 'tool backends: settings of another version look editable');
    await shot('settings-data-owner', dialog);
    await context.close();
  }

  // 6. One install or update review.
  for (const [theme, width] of [['dark', 1440], ['light', 1440], ['dark', 390]]) {
    const { context, page, vosu, card, shot, writes } = await open('/tools', { theme, width, height: 1200 });
    const available = (id) => page.locator(`.tools-catalog [data-catalog-entry="${id}"]`);
    await available('fresh-tool').getByRole('button', { name: `Install Fresh tool from ${SOURCE}` }).click();
    let dialog = await dialogOf(page, 'Install Fresh tool?');
    const install = dialog.getByRole('button', { name: /^Install/ });
    check(!/plugin/i.test(await dialog.locator('[data-plan-add="fresh-tool"]').textContent()), 'tool backends: the review calls the tool\'s part a plugin');
    check(await install.isDisabled(), 'tool backends: an unanswered review can be confirmed');
    await fits(dialog, 'the install review');
    await shot('install', dialog);
    await dialog.locator('[data-approve="fresh-tool"]').check();
    check(await install.isDisabled(), 'tool backends: the data question can be skipped');
    await dialog.getByRole('radio', { name: `Let the version from ${SOURCE} use it` }).check();
    check(await install.isEnabled(), 'tool backends: an answered review cannot be confirmed');
    // An optional extra makes a new plan, reviewed from the start.
    await dialog.locator('[data-optional="acme.library"]').check();
    await dialog.locator('[data-plan-add="acme.library"]').waitFor({ timeout: 5000 });
    check(await install.isDisabled() && await dialog.locator('input[type="radio"]:checked').count() === 0, 'tool backends: a new plan kept old answers');
    await shot('install-optional', dialog);
    for (const box of await dialog.locator('[data-approve]').all()) await box.check();
    await dialog.getByRole('radio', { name: 'Delete it' }).check();
    await install.click();
    await dialog.locator('.catalog-outcome').waitFor({ timeout: 8000 });
    check((await dialog.locator('.catalog-outcome').textContent()).includes('Fresh tool fresh-tool — Ready'), 'tool backends: the outcome does not show the tool');
    const sent = writes('/confirm')[0].body;
    check(JSON.stringify(sent) === JSON.stringify({ approve: ['acme.library', 'fresh-tool'], data: { 'fresh-tool': 'delete' } }), `tool backends: wrong confirmation ${JSON.stringify(sent)}`);
    await press(dialog, 'Close');

    // A tool without native code is named like any other.
    await available('plain-tool').getByRole('button', { name: `Install Plain tool from ${SOURCE}` }).click();
    dialog = await dialogOf(page, 'Install Plain tool?');
    await press(dialog, 'Install');
    await dialog.locator('.catalog-outcome').waitFor({ timeout: 8000 });
    check((await dialog.locator('.catalog-outcome').textContent()).includes('Plain tool plain-tool — '), 'tool backends: the outcome of a tool without native code lacks its name');
    await press(dialog, 'Close');

    await available('ready').getByRole('button', { name: `Update Beatmap downloader from ${SOURCE}` }).click();
    dialog = await dialogOf(page, 'Update Beatmap downloader?');
    const changes = await dialog.textContent();
    for (const fact of ['What changes from v1.2.0', 'Native code: the same as now', 'New: Read data · vosu.play (if available)', 'Removed: Read data · vosu.skin', 'Changed: Read data · vosu.osu.beatmap (version ^1.0.0 → ^2.0.0)']) {
      check(changes.includes(fact), `tool backends: the update lacks "${fact}"`);
    }
    await fits(dialog, 'the update review');
    await shot('update-page', dialog);
    check(await dialog.locator('[data-approve]').count() === 0, 'tool backends: a page-only update asks for approval');
    await press(dialog, 'Update');
    await dialog.locator('.catalog-outcome').filter({ hasText: 'Updated.' }).waitFor({ timeout: 8000 });
    check(JSON.stringify(writes('/confirm').at(-1).body) === '{"approve":[]}', 'tool backends: a plan without a question sent an answer');
    await press(dialog, 'Close');

    await available('recovered').getByRole('button', { name: `Update Practice from ${SOURCE}` }).click();
    dialog = await dialogOf(page, 'Update Practice?');
    check((await dialog.textContent()).includes('Native code: changed, so it needs your approval'), 'tool backends: changed native code is not named');
    await shot('update-native', dialog);
    await press(dialog, 'Cancel');

    // Files that differ from the installed ones: the same version again.
    await card('changed').getByRole('button', { name: 'Reinstall Collection manager' }).click();
    dialog = await dialogOf(page, 'Reinstall Collection manager?');
    await press(dialog, 'Reinstall');
    await dialog.locator('.catalog-outcome').waitFor({ timeout: 8000 });
    await press(dialog, 'Close');
    check(await card('changed').locator('.tool-card__status > span').nth(1).textContent() === 'Ready', 'tool backends: a reinstall did not fix the card');
    // A local build goes back to the catalog version, with its data question.
    await rowAction(card('local-build'), '[data-tool-action="catalog-version"]');
    dialog = await dialogOf(page, 'Use the catalog version of Tablet area?');
    check((await dialog.textContent()).includes('Your local build stored this'), 'tool backends: the way back does not ask about the local build\'s data');
    await shot('catalog-version', dialog);
    await press(dialog, 'Cancel');
    check(vosu.writes.every((entry) => entry.csrf), 'tool backends: a write lacked its CSRF header');
    await context.close();
  }

  // 7. Replace with local build: one confirmation that also hands over data.
  for (const theme of THEMES) {
    const { context, page, vosu, card, shot, writes, toast } = await open('/tools', { theme });
    const replace = async (id) => {
      const [chooser] = await Promise.all([
        page.waitForEvent('filechooser', { timeout: 8000 }), rowAction(card(id), '[data-tool-action="replace-local"]'),
      ]);
      await chooser.setFiles({ name: 'my-build.zip', mimeType: 'application/zip', buffer: Buffer.from('PK') });
    };
    await replace('official');
    let dialog = await dialogOf(page, 'Replace Map analysis with a local build?');
    const text = await dialog.textContent();
    for (const fact of ['my-build.zip', 'the current version comes back', 'you approve any native code in exactly this file', 'takes over what the version from 18-lab-dev/vosu-tools stored', '90 MB']) {
      check(text.includes(fact), `tool backends: the replacement lacks "${fact}"`);
    }
    await shot('replace', dialog);
    await press(dialog, 'Replace Map analysis with my-build.zip');
    await toast('Replaced Map analysis with my-build.zip.');
    check(JSON.stringify(writes('/import')[0].query) === JSON.stringify({ filename: 'my-build.zip', replace: 'true', approve: 'true', hand_over: 'true' }), 'tool backends: wrong replacement request');
    // The question appeared after the card was drawn, then the build fails.
    vosu.refuse['/api/tools/import'] = { status: 409, body: { code: 'data_owner', error: 'stored data belongs to another version', data_owner: question } };
    await replace('local-build');
    dialog = await dialogOf(page, 'Replace Tablet area with a local build?');
    check(await dialog.locator('[data-data-handover]').count() === 0, 'tool backends: a second local build asks about data again');
    await press(dialog, 'Replace Tablet area with my-build.zip');
    dialog = page.getByRole('dialog', { name: 'Replace Tablet area with a local build?' }).filter({ has: page.locator('[data-data-handover]') });
    await dialog.waitFor({ timeout: 5000 });
    vosu.refuse['/api/tools/import'] = { status: 409, body: { code: 'replacement_failed', error: 'it did not start in time' } };
    await press(dialog, 'Replace Tablet area with my-build.zip');
    await toast('Your build of Tablet area did not start, so the previous version is back: it did not start in time');
    check(writes('/import').map((entry) => entry.query.hand_over ?? 'no').join() === 'true,no,true', 'tool backends: the hand-over was sent without being shown');
    await context.close();
  }

  // 8. Uninstall and what removed tools left behind.
  for (const theme of THEMES) {
    const { context, page, card, shot, writes } = await open('/tools', { theme });
    await rowAction(card('ready'), '[data-tool-action="catalog-uninstall"]');
    let dialog = await dialogOf(page, 'Uninstall Beatmap downloader?');
    check(await dialog.locator('input:checked').count() === 0, 'tool backends: uninstalling preselects a deletion');
    const text = await dialog.locator('[data-removal="ready"]').textContent();
    check(text.includes('tools/settings/ready.json') && text.includes('3 saved settings in ') && text.includes('including any passwords and API keys'),
      `tool backends: uninstalling does not name both settings files: ${text}`);
    await shot('uninstall', dialog);
    await dialog.locator('[data-remove-settings="ready"]').check();
    await press(dialog, 'Uninstall and delete selected');
    await card('ready').waitFor({ state: 'detached', timeout: 8000 });
    check(JSON.stringify(writes('/uninstall')[0].body.remove_settings) === '[{"kind":"tool","id":"ready"}]' && writes('/uninstall')[0].body.remove_data.length === 0,
      'tool backends: uninstalling deleted something that was not chosen');
    const leftover = page.locator('#catalog-leftover');
    await leftover.locator('summary').click();
    check(await leftover.locator('summary h2').textContent() === 'Data and settings of removed tools', 'tool backends: leftovers do not say whose they are');
    await leftover.scrollIntoViewIfNeeded();
    await shot('leftovers', leftover);
    await press(leftover, 'Delete what dev-meter left behind');
    dialog = await dialogOf(page, 'Delete what dev-meter left behind?');
    check(await dialog.locator('[data-remove-data="dev-meter"]').isDisabled() && (await dialog.textContent()).includes('--tool'), 'tool backends: data in use can be deleted');
    await press(dialog, 'Cancel');
    await press(leftover, 'Delete what old-notes left behind');
    dialog = await dialogOf(page, 'Delete what old-notes left behind?');
    await dialog.locator('[data-remove-data="old-notes"]').check();
    await press(dialog, 'Delete selected');
    await page.waitForFunction(() => !document.querySelector('[data-leftover="old-notes"]')?.textContent.includes('tool-data'), null, { timeout: 5000 });
    check(JSON.stringify(writes('/leftover-data/remove')[0].body) === '{"kind":"tool","id":"old-notes","data":true,"settings":false}', 'tool backends: the wrong leftovers were deleted');
    await context.close();
  }

  // 9. The keyboard alone: reach the card, review, answer, and come back.
  {
    const { context, page, card, settled, writes } = await open();
    const focused = () => page.evaluate(() => document.activeElement?.getAttribute('aria-label') ?? document.activeElement?.textContent?.trim());
    const tabTo = async (label, limit = 40) => {
      for (let step = 0; step < limit; step += 1) {
        if (await focused() === label) return true;
        await page.keyboard.press('Tab');
      }
      check(false, `tool backends: Tab never reached "${label}"`);
      return false;
    };
    const enter = async (id) => {
      await page.waitForFunction((key) => document.querySelector(`#tools-root > [data-tool-id="${key}"]`)?.hasAttribute('tabindex'), id, { timeout: 3000 });
      await card(id).focus();
    };
    await enter('approval');
    await tabTo('Review and approve Skin studio');
    await page.keyboard.press('Enter');
    await dialogOf(page, 'Approve Skin studio?');
    await page.keyboard.press('Escape');
    check(await page.getByRole('dialog', { name: 'Approve Skin studio?' }).isVisible(), 'tool backends: Escape must not answer an approval');
    await tabTo('Approve and start Skin studio');
    await page.keyboard.press('Enter');
    await settled('approval', 'Ready');
    await page.waitForFunction(() => document.activeElement?.dataset.toolAction === 'launch', null, { timeout: 3000 })
      .catch(() => check(false, 'tool backends: the keyboard lost its place after an approval'));
    await enter('data-owner');
    await tabTo('Choose what happens to the data of Map notes');
    await page.keyboard.press('Enter');
    const dialog = await dialogOf(page, 'Stored data of Map notes');
    // The first Tab reaches the radio group without choosing anything.
    await page.keyboard.press('Tab');
    check(await page.evaluate(() => document.activeElement?.type) === 'radio' && await dialog.locator('input:checked').count() === 0, 'tool backends: Tab must reach the question without answering it');
    await page.keyboard.press('Space');
    await tabTo('Use the data');
    await page.keyboard.press('Enter');
    await settled('data-owner', 'Ready');
    check(writes('/backend/data')[0]?.body.choice === 'hand_over', 'tool backends: the keyboard gave the wrong answer');
    await context.close();
  }

  // 10. A tool never appears on the Plugins page.
  {
    const { context, page, vosu } = await open('/plugins');
    await page.locator('section.plugins .plugin-row').first().waitFor({ state: 'attached', timeout: 8000 });
    await page.locator('#tool-attention').waitFor({ state: 'visible', timeout: 5000 });
    for (const view of vosu.tools) {
      check(await page.locator(`section.plugins [data-plugin-id="${view.id}"], section.plugins [data-plugin-id="tool.${view.id}"]`).count() === 0, `tool backends: ${view.id} is listed under Plugins`);
    }
    await page.locator('details.plugins-bundled summary').click();
    check(await page.locator('#catalog-leftover').isHidden(), 'tool backends: a tool\'s leftovers are listed under Plugins');
    await context.close();
  }
  report.toolBackends = { states: Object.keys(CARDS).length, shots };
}
