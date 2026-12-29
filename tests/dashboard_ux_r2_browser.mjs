// Batch 1B & 2B Playwright coverage (invoked from tests/dashboard_browser.mjs):
// - Persistent folder/rescan controls on /, /tools, and /plugins
// - Tools empty state copy, create-a-tool.md Authoring guide link, invalid tool card detail
// - Plugins local-folder button, process plugin Logs modal (empty, refresh, copy, XSS safety),
//   and approval dialog focus (does not pre-focus Cancel)
// - Inline "Copied" feedback on overlay URL/resolution copy buttons, #capability-warning
//   "Copy command" button, and Catalog sources placeholder/helper text
// - #updater-warning quarantine banner & Clear failed update CSRF POST
// - Settings "Check for updates" button (latest, managedExternally, available, majorAvailable, error)
// - #migration-summary banner (XSS-safe textContent, /tools & /plugins links, Dismiss CSRF POST).

const AUTHORING_GUIDE = 'https://github.com/18-lab-dev/vosu/blob/v2/main/docs/tools/create-a-tool.md';

async function installClipboardSpy(page) {
  await page.addInitScript(() => {
    window.__copiedTexts = [];
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: {
        writeText: async (text) => { window.__copiedTexts.push(String(text)); },
      },
    });
  });
}

// A row control is either the row's visible primary action or an item in
// its ⋯ menu (dashboard-list.js rowMenu); open the menu only when needed.
export async function rowAction(row, selector) {
  const control = row.locator(selector);
  if (!await control.isVisible()) await row.locator('[aria-haspopup="menu"]').click();
  await control.click();
}

export async function runUxR2Checks({ browser, watchBrowser, diagnostics, failures, check, report, DASHBOARD }) {
  async function openSpyRouted(path, routes = []) {
    const context = await browser.newContext({ viewport: { width: 1280, height: 900 } });
    watchBrowser(context, diagnostics);
    const page = await context.newPage();
    await installClipboardSpy(page);
    page.on('pageerror', (error) => failures.push(`${path}: page error ${error.message}`));
    for (const [url, handler] of routes) await page.route(url, handler);
    await page.goto(DASHBOARD + path, { waitUntil: 'domcontentloaded' });
    return { context, page };
  }

  report.uxR2 = {};

  // 1. Overlays (/): persistent Open overlays folder + Rescan + inline Copied + capability warning copy.
  {
    let openRootCalls = 0;
    let searchCalls = 0;
    const { context, page } = await openSpyRouted('/', [
      [`${DASHBOARD}/api/counters/open-root`, (route) => {
        if (route.request().method() === 'POST') openRootCalls += 1;
        return route.fulfill({ json: { status: 'opened' } });
      }],
      [`${DASHBOARD}/api/counters/search/*`, async (route) => {
        searchCalls += 1;
        return route.continue();
      }],
      [`${DASHBOARD}/api/dashboard/status`, (route) => route.fulfill({
        json: { available: true, connections: {}, instances: [], capability_warning: 'Missing CAP_SYS_PTRACE permission.' },
      })],
    ]);
    await page.locator('#counter-results > .counter-card').first().waitFor({ timeout: 8000 });

    const openBtn = page.locator('.page-head .page-actions [data-action="open-overlays-root"]');
    const rescanBtn = page.locator('.page-head .page-actions [data-action="rescan-overlays"]');
    check(await openBtn.isVisible() && await rescanBtn.isVisible(),
      'ux-r2 overlays: Open overlays folder and Rescan buttons must stay visible when overlays exist');

    await openBtn.click();
    await page.waitForFunction(() => document.querySelector('#toast .toast__message')?.textContent === 'Opened the overlays folder.', null, { timeout: 5000 });
    check(openRootCalls === 1, `ux-r2 overlays: Open overlays folder must POST /api/counters/open-root, got ${openRootCalls}`);

    const beforeRescan = searchCalls;
    await rescanBtn.click();
    await page.waitForFunction(() => document.querySelector('#toast .toast__message')?.textContent?.startsWith('Overlays rescanned'), null, { timeout: 5000 });
    check(searchCalls > beforeRescan, `ux-r2 overlays: Rescan must reload the overlay list (${beforeRescan} -> ${searchCalls})`);

    // Inline "Copied" feedback on overlay URL button (preserving <code>) and resolution menu item.
    const urlBtn = page.locator('.counter-card__url').first();
    const originalCode = await urlBtn.locator('code').textContent();
    await urlBtn.click();
    check(await urlBtn.getAttribute('data-copied') === 'true'
      && await urlBtn.locator('.counter-card__url-action').textContent() === 'Copied'
      && await urlBtn.locator('code').textContent() === originalCode,
      'ux-r2 overlays: clicking URL copy button must show inline Copied while preserving URL code');
    await page.waitForFunction(
      () => document.querySelector('.counter-card__url')?.getAttribute('data-copied') === null
        && document.querySelector('.counter-card__url .counter-card__url-action')?.textContent === 'Copy URL',
      null, { timeout: 4000 },
    );

    const firstCard = page.locator('.counter-card').first();
    await firstCard.locator('.card-menu-toggle').click();
    const resBtn = firstCard.locator('[data-action="copy-metadata"][data-copy-label="Resolution"]');
    await resBtn.click();
    check(await resBtn.getAttribute('data-copied') === 'true' && await resBtn.textContent() === 'Copied',
      'ux-r2 overlays: clicking resolution copy button must set inline Copied state');

    // Capability warning Copy command button.
    const capCopy = page.locator('#capability-warning [data-action="copy-setup-command"]');
    await capCopy.waitFor({ state: 'visible', timeout: 6000 });
    await capCopy.click();
    const copied = await page.evaluate(() => window.__copiedTexts);
    check(copied.includes('vosu --setup'), `ux-r2 status: Copy command must copy vosu --setup, got ${JSON.stringify(copied)}`);
    check(await capCopy.getAttribute('data-copied') === 'true' && await capCopy.textContent() === 'Copied',
      'ux-r2 status: Copy command button must show inline Copied feedback');
    report.uxR2.overlays = { openRootCalls, searchCalls, copiedCount: copied.length };
    await context.close();
  }

  // 2. Tools (/tools): header Open tools folder + Rescan, invalid tool status_detail on card,
  //    updated empty state copy + Open tools folder + create-a-tool.md Authoring guide link.
  {
    let openToolsCalls = 0;
    let rescanToolsCalls = 0;
    let toolsListCalls = 0;
    let toolsPayload = [
      {
        id: 'broken.manifest',
        name: 'Broken Manifest Tool',
        version: '0.1.0',
        source: 'user',
        status: 'invalid',
        status_detail: "manifest.toml: missing required field 'entry'",
        trusted: false,
        enabled: false,
        fixture: false,
        requires: [],
        optional: [],
      },
    ];
    const { context, page } = await openSpyRouted('/tools', [
      [`${DASHBOARD}/api/tools`, (route) => {
        toolsListCalls += 1;
        return route.fulfill({ json: { tools: toolsPayload } });
      }],
      [`${DASHBOARD}/api/tools/open-root`, (route) => {
        if (route.request().method() === 'POST') openToolsCalls += 1;
        return route.fulfill({ json: { status: 'opened' } });
      }],
      [`${DASHBOARD}/api/tools/rescan`, (route) => {
        if (route.request().method() === 'POST') rescanToolsCalls += 1;
        return route.fulfill({ json: { status: 'rescanned' } });
      }],
    ]);

    const invalidCard = page.locator('#tools-root > [data-tool-id="broken.manifest"]');
    await invalidCard.waitFor({ timeout: 6000 });
    const invalidError = await invalidCard.locator('.tool-card__error').textContent();
    check(invalidError?.includes("missing required field 'entry'"),
      `ux-r2 tools: invalid tool card must render status_detail directly on card, got ${JSON.stringify(invalidError)}`);

    const headerOpen = page.locator('.page-head .page-actions [data-tools-action="open-root"]');
    const headerRescan = page.locator('.page-head .page-actions [data-tools-action="rescan"]');
    check(await headerOpen.isVisible() && await headerRescan.isVisible(),
      'ux-r2 tools: Open tools folder and Rescan buttons must appear in Tools header');

    await headerOpen.click();
    await page.waitForFunction(() => document.querySelector('#toast .toast__message')?.textContent === 'Opened the tools folder.', null, { timeout: 5000 });
    check(openToolsCalls === 1, `ux-r2 tools: header Open tools folder must POST /api/tools/open-root, got ${openToolsCalls}`);

    // Switch tools payload to empty and click Rescan so empty state renders.
    toolsPayload = [];
    const beforeRefresh = toolsListCalls;
    await headerRescan.click();
    await page.locator('#tools-root > .empty-state').waitFor({ timeout: 6000 });
    check(rescanToolsCalls === 1 && toolsListCalls > beforeRefresh,
      `ux-r2 tools: Rescan must POST /api/tools/rescan and refresh /api/tools (${rescanToolsCalls}, ${beforeRefresh}->${toolsListCalls})`);

    const emptyText = await page.locator('#tools-root > .empty-state p').textContent();
    check(emptyText?.includes('Available') && emptyText.includes('tools folder') && emptyText.includes('vosu --tool <directory>'),
      `ux-r2 tools: empty state copy must mention Available, tools folder, and vosu --tool <directory>, got ${JSON.stringify(emptyText)}`);
    const guideHref = await page.locator('#tools-root > .empty-state a', { hasText: 'Authoring guide' }).getAttribute('href');
    check(guideHref === AUTHORING_GUIDE, `ux-r2 tools: Authoring guide href must point to create-a-tool.md, got ${JSON.stringify(guideHref)}`);
    await page.locator('#tools-root > .empty-state [data-tools-action="open-root"]').click();
    await page.waitForTimeout(200);
    check(openToolsCalls === 2, `ux-r2 tools: empty state Open tools folder must POST /api/tools/open-root, got ${openToolsCalls}`);
    report.uxR2.tools = { openToolsCalls, rescanToolsCalls, guideHref };
    await context.close();
  }

  // 3. Plugins (/plugins): Open local plugins folder, process plugin Logs modal (empty -> refresh -> copy),
  //    in-process plugins omit Logs, approval dialog does not pre-focus Cancel.
  {
    let openPluginsCalls = 0;
    let logCalls = 0;
    let logLines = [];
    const { context, page } = await openSpyRouted('/plugins', [
      [`${DASHBOARD}/api/plugins`, (route) => route.fulfill({
        json: {
          plugins: [
            { id: 'vosu.osu', name: 'osu!', runtime: 'in-process', trust: 'bundled', state: 'running', has_settings: true },
            {
              id: 'acme.proc',
              name: 'Process Worker',
              version: '1.0.0',
              runtime: 'process',
              trust: 'user',
              state: 'approval_required',
              folder_trust: true,
              linux_user_namespaces: true,
              generation: 1,
              approval: { manifest_sha256: 'a'.repeat(64), library_sha256: 'b'.repeat(64) },
              provenance: { path: '/tmp/acme-proc' },
              provides: [],
              requires: [],
              optional: [],
            },
          ],
        },
      })],
      [`${DASHBOARD}/api/catalog/installed`, (route) => route.fulfill({ json: { packages: [] } })],
      [`${DASHBOARD}/api/plugins/open-root`, (route) => {
        if (route.request().method() === 'POST') openPluginsCalls += 1;
        return route.fulfill({ json: { status: 'opened' } });
      }],
      [`${DASHBOARD}/api/plugins/acme.proc/logs`, (route) => {
        logCalls += 1;
        return route.fulfill({ json: { id: 'acme.proc', lines: logLines } });
      }],
    ]);

    const procRow = page.locator('[data-plugin-id="acme.proc"]');
    await procRow.waitFor({ timeout: 6000 });
    const openPluginsBtn = page.locator('.page-head .page-actions [data-plugins-action="open-root"]');
    check(await openPluginsBtn.isVisible(), 'ux-r2 plugins: Open local plugins folder button must appear in header');
    const introText = await page.locator('section.plugins .plugins__intro').textContent();
    check(introText?.includes('local plugins folder') && introText.includes('startup'),
      `ux-r2 plugins: intro must hint that dropping a folder loads on startup, got ${JSON.stringify(introText)}`);
    await openPluginsBtn.click();
    await page.waitForFunction(() => document.querySelector('#toast .toast__message')?.textContent === 'Opened the local plugins folder.', null, { timeout: 5000 });
    check(openPluginsCalls === 1, `ux-r2 plugins: Open local plugins folder must POST /api/plugins/open-root, got ${openPluginsCalls}`);

    // Bundled in-process plugin must not show Logs.
    await page.locator('details.plugins-bundled summary').click();
    check(await page.locator('[data-plugin-id="vosu.osu"] [data-plugin-action="logs"]').count() === 0,
      'ux-r2 plugins: in-process plugins must not show a Logs button');

    // Process plugin Logs modal: empty -> refresh -> captured lines + Copy.
    await rowAction(procRow, '[data-plugin-action="logs"]');
    const logsDialog = page.locator('dialog.logs-dialog[open]');
    await logsDialog.waitFor({ timeout: 6000 });
    await page.waitForFunction(
      () => document.querySelector('dialog.logs-dialog .logs-dialog__status')?.textContent === 'No stdout/stderr output captured yet.',
      null, { timeout: 5000 },
    );
    check(await logsDialog.locator('[data-logs-action="copy"]').isDisabled(),
      'ux-r2 plugins: Copy button must be disabled when no log lines exist');

    logLines = ['[stdout] started worker', '<img src=x onerror="window.__logXss=1">[stderr] warning'];
    await logsDialog.locator('[data-logs-action="refresh"]').click();
    await logsDialog.locator('.logs-dialog__output').waitFor({ state: 'visible', timeout: 5000 });
    const logText = await logsDialog.locator('.logs-dialog__output').textContent();
    const xss = await page.evaluate(() => window.__logXss ?? null);
    check(logText.includes('[stdout] started worker') && logText.includes('<img src=x') && xss === null,
      `ux-r2 plugins: Logs <pre> must render lines safely as text, got ${JSON.stringify({ logText, xss })}`);

    const copyLogsBtn = logsDialog.locator('[data-logs-action="copy"]');
    await copyLogsBtn.click();
    const copiedLogs = await page.evaluate(() => window.__copiedTexts);
    check(copiedLogs.at(-1) === logLines.join('\n') && await copyLogsBtn.getAttribute('data-copied') === 'true',
      `ux-r2 plugins: Copy logs must copy lines and show Copied feedback, got ${JSON.stringify(copiedLogs)}`);

    // Fallback copy inside open modal <dialog> (when navigator.clipboard is absent):
    // must mount textarea inside the open dialog, select the real text, restore focus,
    // and reject without flashing Copied when execCommand('copy') returns false.
    const fallbackResult = await page.evaluate(async () => {
      const dialog = document.querySelector('dialog.logs-dialog[open]');
      const copyBtn = dialog.querySelector('[data-logs-action="copy"]');
      delete copyBtn.dataset.copied;
      copyBtn.textContent = 'Copy';
      const savedClipboard = Object.getOwnPropertyDescriptor(navigator, 'clipboard');
      Object.defineProperty(navigator, 'clipboard', { configurable: true, value: undefined });
      const origExec = document.execCommand.bind(document);
      let captured = null;
      let parentIsDialog = false;
      let execReturn = true;
      document.execCommand = (cmd) => {
        if (cmd === 'copy') {
          const active = document.activeElement;
          captured = active instanceof HTMLTextAreaElement
            ? active.value.slice(active.selectionStart, active.selectionEnd)
            : '';
          parentIsDialog = active?.parentElement === dialog;
          return execReturn;
        }
        return origExec(cmd);
      };
      try {
        copyBtn.focus();
        copyBtn.click();
        await new Promise((r) => setTimeout(r, 30));
        const okCopied = copyBtn.dataset.copied === 'true';
        const okFocusRestored = document.activeElement === copyBtn;

        delete copyBtn.dataset.copied;
        copyBtn.textContent = 'Copy';
        execReturn = false;
        copyBtn.click();
        await new Promise((r) => setTimeout(r, 30));
        const rejectedFlashed = copyBtn.dataset.copied === 'true';
        const toastTone = document.querySelector('#toast')?.getAttribute('data-tone');
        return { captured, parentIsDialog, okCopied, okFocusRestored, rejectedFlashed, toastTone };
      } finally {
        document.execCommand = origExec;
        if (savedClipboard) Object.defineProperty(navigator, 'clipboard', savedClipboard);
      }
    });
    check(fallbackResult.captured === logLines.join('\n') && fallbackResult.parentIsDialog && fallbackResult.okCopied && fallbackResult.okFocusRestored,
      `ux-r2 plugins: fallback copyText inside modal dialog must copy text from dialog host and restore focus ${JSON.stringify(fallbackResult)}`);
    check(!fallbackResult.rejectedFlashed && fallbackResult.toastTone === 'error',
      `ux-r2 plugins: failed execCommand('copy') must not flash Copied and must show error toast ${JSON.stringify(fallbackResult)}`);
    await logsDialog.getByRole('button', { name: 'Close', exact: true }).click();

    // Concurrent initial load vs Refresh race: slower initial response must not overwrite newer Refresh.
    let releaseStale;
    const staleGate = new Promise((resolve) => { releaseStale = resolve; });
    let raceCall = 0;
    await page.route(`${DASHBOARD}/api/plugins/acme.proc/logs`, async (route) => {
      raceCall += 1;
      if (raceCall === 1) {
        await staleGate;
        return route.fulfill({ json: { id: 'acme.proc', lines: ['stale initial line'] } });
      }
      return route.fulfill({ json: { id: 'acme.proc', lines: ['fresh refreshed line'] } });
    });
    await rowAction(procRow, '[data-plugin-action="logs"]');
    const raceDialog = page.locator('dialog.logs-dialog[open]');
    await raceDialog.waitFor({ timeout: 6000 });
    await raceDialog.locator('[data-logs-action="refresh"]').click();
    await raceDialog.locator('.logs-dialog__output').waitFor({ state: 'visible', timeout: 5000 });
    releaseStale();
    await page.waitForTimeout(200);
    const raceText = await raceDialog.locator('.logs-dialog__output').textContent();
    check(raceText === 'fresh refreshed line',
      `ux-r2 plugins: stale initial log load must not overwrite newer Refresh output, got ${JSON.stringify(raceText)}`);
    await raceDialog.getByRole('button', { name: 'Close', exact: true }).click();

    // Approval dialog: must not pre-focus Cancel, must keep single OS permissions warning.
    await procRow.getByRole('button', { name: /Review/ }).click();
    const approvalDialog = page.locator('dialog.plugin-approval[open]');
    await approvalDialog.waitFor({ timeout: 6000 });
    const approvalFocus = await page.evaluate(() => {
      const dialog = document.querySelector('dialog.plugin-approval[open]');
      const warning = dialog?.querySelectorAll('.plugin-approval__warning');
      return {
        activeText: document.activeElement?.textContent?.trim() ?? '',
        isCancelFocused: document.activeElement?.tagName === 'BUTTON' && document.activeElement?.textContent?.trim() === 'Cancel',
        warningCount: warning?.length ?? 0,
        warningText: warning?.[0]?.textContent ?? '',
      };
    });
    check(!approvalFocus.isCancelFocused, `ux-r2 plugins: approval dialog must not pre-focus Cancel ${JSON.stringify(approvalFocus)}`);
    check(approvalFocus.warningCount === 1 && approvalFocus.warningText.includes('OS account'),
      `ux-r2 plugins: approval dialog must keep single clear OS permissions warning ${JSON.stringify(approvalFocus)}`);
    check(await approvalDialog.getByRole('checkbox', { name: 'Trust this local folder across rebuilds' }).isChecked(),
      'ux-r2 plugins: reviewing widened capabilities must preserve established folder trust by default');
    await approvalDialog.getByRole('button', { name: /Cancel/ }).click();
    report.uxR2.plugins = { openPluginsCalls, logCalls, isCancelFocused: approvalFocus.isCancelFocused };
    await context.close();
  }

  // 4. Settings (/settings): Catalog sources placeholder and helper text mention owner/repo and GitHub URLs.
  {
    const { context, page } = await openSpyRouted('/settings', [
      [`${DASHBOARD}/api/catalog/sources`, (route) => route.fulfill({
        json: {
          sources: [
            { source: '18-lab-dev/vosu-tools', enabled: true, official: true, trusted: true, form: 'github', status: 'ok', entries: 1, order: 0 },
          ],
        },
      })],
    ]);
    const input = page.locator('#catalog-sources .catalog-source-row input[type="text"]').first();
    await input.waitFor({ timeout: 6000 });
    const placeholder = await input.getAttribute('placeholder');
    const formatHint = await page.locator('#catalog-sources .catalog-sources__format-hint').textContent();
    check(placeholder?.includes('owner/repo') && placeholder.includes('https://github.com/owner/repo') && placeholder.includes('releases/tag/v1.0.0'),
      `ux-r2 settings: source placeholder must show owner/repo and GitHub URLs, got ${JSON.stringify(placeholder)}`);
    check(formatHint?.includes('owner/repo') && formatHint.includes('https://github.com/owner/repo') && formatHint.includes('/releases/tag/v1.0.0'),
      `ux-r2 settings: source format hint must explain owner/repo and GitHub URLs, got ${JSON.stringify(formatHint)}`);
    report.uxR2.catalogSources = { placeholder, formatHint };
    await context.close();
  }

  // 5. Updater quarantine banner (#updater-warning) & Clear failed update CSRF POST.
  {
    let clearRequests = [];
    let updaterWarning = 'Previous update 2.1.0 failed health check and was quarantined. <img src=x onerror="window.__updXss=1">';
    const { context, page } = await openSpyRouted('/', [
      [`${DASHBOARD}/api/dashboard/status`, (route) => route.fulfill({
        json: { available: true, connections: {}, instances: [], updater_warning: updaterWarning, import_warning: 'The import failed. <img src=x onerror="window.__updXss=1">' },
      })],
      [`${DASHBOARD}/api/updater/clear-quarantine`, (route) => {
        clearRequests.push({
          method: route.request().method(),
          csrf: route.request().headers()['x-vosu-csrf'] ?? '',
        });
        updaterWarning = null;
        return route.fulfill({ json: { ok: true } });
      }],
    ]);
    const banner = page.locator('#updater-warning');
    await banner.waitFor({ state: 'visible', timeout: 6000 });
    const bannerText = await banner.textContent();
    const updXss = await page.evaluate(() => ({
      flag: window.__updXss ?? null,
      injected: document.querySelectorAll('#updater-warning img, #updater-warning script').length,
    }));
    check(bannerText?.includes('Previous update 2.1.0 failed health check') && updXss.flag === null && updXss.injected === 0,
      `ux-r2 updater-warning: must render warning safely as text ${JSON.stringify({ bannerText, updXss })}`);

    const importText = await page.locator('#import-warning').textContent();
    check(importText === 'Import: The import failed. <img src=x onerror="window.__updXss=1">',
      `ux-r2 import-warning: must render the warning as text ${JSON.stringify(importText)}`);

    const clearBtn = banner.locator('[data-action="clear-updater-quarantine"]');
    check((await clearBtn.textContent())?.trim() === 'Clear failed update',
      'ux-r2 updater-warning: must render Clear failed update button');
    await clearBtn.click();
    await banner.waitFor({ state: 'hidden', timeout: 6000 });
    const toastTone = await page.locator('#toast').getAttribute('data-tone');
    const toastText = await page.locator('#toast .toast__message').textContent();
    check(clearRequests.length === 1 && clearRequests[0].method === 'POST' && clearRequests[0].csrf.length > 0,
      `ux-r2 updater-warning: Clear failed update must POST /api/updater/clear-quarantine with X-Vosu-CSRF ${JSON.stringify(clearRequests)}`);
    check(toastTone === 'success' && toastText?.toLowerCase().includes('cleared'),
      `ux-r2 updater-warning: Clear failed update must show success toast ${JSON.stringify({ toastTone, toastText })}`);
    report.uxR2.updaterWarning = { clearCalls: clearRequests.length, toastTone };
    await context.close();
  }

  // 6. Manual "Check for updates" button on /settings (latest, managedExternally, available, majorAvailable, error).
  {
    let checkResponse = { status: 'latest' };
    const checkRequests = [];
    const { context, page } = await openSpyRouted('/settings', [
      [`${DASHBOARD}/api/dashboard/status`, (route) => route.fulfill({
        json: { available: true, connections: {}, instances: [] },
      })],
      [`${DASHBOARD}/api/updater/check`, (route) => {
        checkRequests.push({
          method: route.request().method(),
          csrf: route.request().headers()['x-vosu-csrf'] ?? '',
        });
        return route.fulfill({ json: checkResponse });
      }],
    ]);
    await page.waitForFunction(() => {
      const form = document.querySelector('#runtime-settings');
      return form && !form.inert && !form.hasAttribute('aria-busy');
    }, null, { timeout: 6000 });
    const checkBtn = page.locator('#runtime-settings [data-action="check-updates"]');
    check(await checkBtn.isVisible() && (await checkBtn.textContent())?.trim() === 'Check for updates',
      'ux-r2 settings: Check for updates button must be visible inside #runtime-settings');

    // latest
    await checkBtn.click();
    await page.waitForFunction(
      () => document.querySelector('#toast .toast__message')?.textContent === 'vosu is already up to date.',
      null, { timeout: 5000 },
    );
    check(await page.locator('#toast').getAttribute('data-tone') === 'info',
      'ux-r2 check-updates: latest must show info toast');

    // managedExternally
    checkResponse = { status: 'managedExternally' };
    await checkBtn.click();
    await page.waitForFunction(
      () => document.querySelector('#toast .toast__message')?.textContent === 'Updates are managed externally.',
      null, { timeout: 5000 },
    );
    check(await page.locator('#toast').getAttribute('data-tone') === 'info',
      'ux-r2 check-updates: managedExternally must show info toast');

    // noFiles
    checkResponse = { status: 'noFiles' };
    await checkBtn.click();
    await page.waitForFunction(
      () => document.querySelector('#toast .toast__message')?.textContent === 'No update package found for this platform.',
      null, { timeout: 5000 },
    );
    check(await page.locator('#toast').getAttribute('data-tone') === 'warn',
      'ux-r2 check-updates: noFiles must show warn toast');

    // available without a valid version must show an error toast without clearing dismissed state or revealing banner.
    await page.evaluate(() => window.localStorage.setItem('vosu.update-dismissed.v1', '2.1.0'));
    checkResponse = { status: 'available', update: { version: '   ' } };
    await checkBtn.click();
    await page.waitForFunction(
      () => document.querySelector('#toast')?.getAttribute('data-tone') === 'error'
        && document.querySelector('#toast .toast__message')?.textContent?.includes('missing update version'),
      null, { timeout: 5000 },
    );
    check(await page.locator('#update-notice').isHidden()
      && await page.evaluate(() => window.localStorage.getItem('vosu.update-dismissed.v1') === '2.1.0'),
      'ux-r2 check-updates: missing-version available must keep banner hidden and preserve dismissed version');

    // available
    checkResponse = { status: 'available', update: { version: '2.2.0', major: false } };
    await checkBtn.click();
    await page.locator('#update-notice').waitFor({ state: 'visible', timeout: 5000 });
    check(await page.locator('#update-notice').getAttribute('data-version') === '2.2.0'
      && await page.evaluate(() => document.querySelector('.status-update')?.hidden === false)
      && await page.locator('#toast .toast__message').textContent() === 'Update available.',
      'ux-r2 check-updates: available must surface #update-notice and enable .status-update immediately');

    // Dismissing with "Later" reveals the .status-update chip; manually checking again must re-surface #update-notice.
    await page.locator('#update-notice [data-action="dismiss-update"]').click();
    await page.locator('#update-notice').waitFor({ state: 'hidden', timeout: 5000 });
    check(await page.locator('.status-update').isVisible(),
      'ux-r2 check-updates: dismissing #update-notice must reveal the .status-update chip');
    await checkBtn.click();
    await page.locator('#update-notice').waitFor({ state: 'visible', timeout: 5000 });

    // majorAvailable (also verifies top-level version/releaseUrl normalization when result.update is absent)
    checkResponse = {
      status: 'majorAvailable',
      version: '3.0.0',
      releaseUrl: 'https://github.com/18-lab-dev/vosu/releases/tag/v3.0.0',
    };
    await checkBtn.click();
    await page.waitForFunction(
      () => document.querySelector('#update-notice')?.dataset.version === '3.0.0'
        && document.querySelector('#update-notice')?.dataset.major === 'true',
      null, { timeout: 5000 },
    );
    check(await page.locator('#update-notice .update-notice__major').isVisible()
      && await page.locator('#update-notice [data-role="release-url"]').getAttribute('href') === 'https://github.com/18-lab-dev/vosu/releases/tag/v3.0.0',
      'ux-r2 check-updates: majorAvailable must show the major update block and release link');

    // error
    checkResponse = { status: 'error', message: 'GitHub API rate limit exceeded.' };
    await checkBtn.click();
    await page.waitForFunction(
      () => document.querySelector('#toast .toast__message')?.textContent === 'GitHub API rate limit exceeded.',
      null, { timeout: 5000 },
    );
    check(await page.locator('#toast').getAttribute('data-tone') === 'error',
      'ux-r2 check-updates: error status must show error toast');
    check(checkRequests.length === 8 && checkRequests.every((req) => req.method === 'POST' && req.csrf.length > 0),
      `ux-r2 check-updates: every check must POST /api/updater/check with X-Vosu-CSRF ${JSON.stringify(checkRequests)}`);
    report.uxR2.checkUpdates = { calls: checkRequests.length };
    await context.close();
  }

  // 7. 1.x -> 2.0 Migration summary banner (#migration-summary): hidden when empty,
  //    XSS-safe textContent on tool names, /tools & /plugins links, Dismiss CSRF POST.
  {
    let migrationSummary = { disabled_legacy_tools: [], pending_replacements: [], migrated_sources: 0 };
    const dismissRequests = [];
    const { context, page } = await openSpyRouted('/', [
      [`${DASHBOARD}/api/dashboard/status`, (route) => route.fulfill({
        json: { available: true, connections: {}, instances: [], migration_summary: migrationSummary },
      })],
      [`${DASHBOARD}/api/migration/dismiss`, (route) => {
        dismissRequests.push({
          method: route.request().method(),
          csrf: route.request().headers()['x-vosu-csrf'] ?? '',
        });
        migrationSummary = null;
        return route.fulfill({ json: { ok: true } });
      }],
    ]);
    await page.locator('#counter-results > .counter-card').first().waitFor({ timeout: 8000 });
    check(await page.locator('#migration-summary').isHidden(),
      'ux-r2 migration-summary: empty summary must remain hidden');

    // Populate summary with XSS probe in tool name; next status poll renders it.
    migrationSummary = {
      disabled_legacy_tools: ['legacy-helper', '<img src=x onerror="window.__migrationXss=1">'],
      pending_replacements: ['vosulay-editor'],
      migrated_sources: 2,
    };
    const migBanner = page.locator('#migration-summary');
    await migBanner.waitFor({ state: 'visible', timeout: 6000 });
    const migState = await page.evaluate(() => ({
      text: document.querySelector('#migration-summary p')?.textContent ?? '',
      toolsHref: document.querySelector('#migration-summary a[href="/tools"]')?.textContent?.trim() ?? '',
      pluginsHref: document.querySelector('#migration-summary a[href="/plugins"]')?.textContent?.trim() ?? '',
      xssFlag: window.__migrationXss ?? null,
      injected: document.querySelectorAll('#migration-summary img, #migration-summary script').length,
    }));
    check(migState.text.includes('Imported from vosu 1.x:')
      && migState.text.includes('2 catalog sources migrated')
      && migState.text.includes('legacy-helper')
      && migState.text.includes('<img src=x onerror="window.__migrationXss=1">')
      && migState.text.includes('vosulay-editor'),
      `ux-r2 migration-summary: must render plain-English summary with all items ${JSON.stringify(migState)}`);
    check(migState.xssFlag === null && migState.injected === 0,
      `ux-r2 migration-summary: tool names must render via textContent without HTML injection ${JSON.stringify(migState)}`);
    check(migState.toolsHref === 'Open Tools' && migState.pluginsHref === 'Open Plugins',
      `ux-r2 migration-summary: must include Open Tools (/tools) and Open Plugins (/plugins) links ${JSON.stringify(migState)}`);

    await migBanner.locator('[data-action="dismiss-migration-summary"]').click();
    await migBanner.waitFor({ state: 'hidden', timeout: 6000 });
    check(dismissRequests.length === 1 && dismissRequests[0].method === 'POST' && dismissRequests[0].csrf.length > 0,
      `ux-r2 migration-summary: Dismiss must POST /api/migration/dismiss with X-Vosu-CSRF ${JSON.stringify(dismissRequests)}`);
    report.uxR2.migrationSummary = { dismissCalls: dismissRequests.length };
    await context.close();
  }

  // 7b. Migration intents: a resolved replacement installs only through the ordinary
  //     plan review; conflict/collision/retryable rows explain themselves and offer no
  //     install; "Check catalogs" refreshes; intent text never injects HTML.
  {
    const installBodies = [];
    const refreshRequests = [];
    const intent = (intent_id, legacy_id, kind, status, target_id) => ({
      intent_id, legacy_id, official_source: '18-lab-dev/vosu-tools', kind, status, ...(target_id ? { target_id } : {}),
    });
    const migrationSummary = {
      disabled_legacy_tools: [],
      pending_replacements: ['map-analysis', 'practice', 'downloader', 'skin-studio', '<img src=x onerror="window.__intentXss=1">'],
      migrated_sources: 0,
      intents: [
        intent('i-ready', 'map-analysis', 'official_tool_replacement', { state: 'resolved' }, 'map-analysis-v2'),
        intent('i-conflict', 'practice', 'official_tool_replacement', { state: 'conflict', candidates: [], message: 'duplicate replaces claim' }),
        intent('i-collision', 'downloader', 'af2_cross_kind_transfer', { state: 'collision', path_hint: 'plugins/vosu.tools.downloader' }),
        intent('i-retry', 'skin-studio', 'official_tool_replacement', { state: 'retryable_error', message: 'catalog fetch timed out' }),
        intent('i-xss', '<img src=x onerror="window.__intentXss=1">', 'official_tool_replacement', { state: 'pending' }),
        intent('i-done', 'lazer-library', 'af2_cross_kind_transfer', { state: 'completed' }),
      ],
    };
    const { context, page } = await openSpyRouted('/', [
      [`${DASHBOARD}/api/dashboard/status`, (route) => route.fulfill({
        json: { available: true, connections: {}, instances: [], migration_summary: migrationSummary },
      })],
      [`${DASHBOARD}/api/catalog/install`, (route) => {
        installBodies.push({ body: route.request().postDataJSON(), csrf: route.request().headers()['x-vosu-csrf'] ?? '' });
        return route.fulfill({ json: { plan_id: 'plan-mig', adds: [], errors: ['test plan only'] } });
      }],
      [`${DASHBOARD}/api/catalog/refresh`, (route) => {
        refreshRequests.push(route.request().method());
        return route.fulfill({ json: { ok: true } });
      }],
    ]);
    const banner = page.locator('#migration-summary');
    await banner.waitFor({ state: 'visible', timeout: 8000 });
    const rows = await page.evaluate(() => Object.fromEntries([...document.querySelectorAll('#migration-summary [data-intent]')]
      .map((row) => [row.dataset.intent, { state: row.dataset.state, text: row.textContent, install: Boolean(row.querySelector('[data-action="install-migration-intent"]')) }])));
    const injected = await page.evaluate(() => ({
      flag: window.__intentXss ?? null,
      nodes: document.querySelectorAll('#migration-summary img, #migration-summary script').length,
      summary: document.querySelector('#migration-summary p')?.textContent ?? '',
    }));
    check(Object.keys(rows).sort().join(',') === 'i-collision,i-conflict,i-ready,i-retry,i-xss',
      `ux-r2 migration-intents: every non-completed intent is listed once ${JSON.stringify(rows)}`);
    check(rows['i-ready']?.install && rows['i-ready'].text.includes('map-analysis-v2')
      && !rows['i-conflict']?.install && !rows['i-collision']?.install && !rows['i-retry']?.install && !rows['i-xss']?.install,
      `ux-r2 migration-intents: only the resolved intent offers install ${JSON.stringify(rows)}`);
    check(rows['i-conflict']?.text.includes('nothing was picked') && rows['i-collision']?.text.includes('plugins/vosu.tools.downloader')
      && rows['i-retry']?.text.includes('catalog fetch timed out'),
      `ux-r2 migration-intents: conflict, collision and retryable rows explain themselves ${JSON.stringify(rows)}`);
    check(injected.flag === null && injected.nodes === 0 && !injected.summary.includes('pending 2.0 replacement'),
      `ux-r2 migration-intents: text-only rendering and no duplicate legacy pending list ${JSON.stringify(injected)}`);

    // The strip row stays one line: the one ready replacement is inline, the
    // per-intent rows and Check catalogs open behind Details.
    check(await banner.locator('[data-action="install-migration-ready"]').textContent() === 'Install map-analysis-v2'
      && await banner.locator('.migration-summary__details').isHidden(),
      'ux-r2 migration-intents: details start folded with the ready install inline');
    await banner.locator('[data-action="toggle-migration-details"]').click();
    await banner.locator('[data-action="refresh-migration-catalogs"]').click();
    await page.waitForFunction(() => document.querySelector('#toast')?.textContent?.includes('Catalogs checked'), null, { timeout: 4000 });
    check(refreshRequests.length === 1 && refreshRequests[0] === 'POST',
      `ux-r2 migration-intents: Check catalogs must POST /api/catalog/refresh ${JSON.stringify(refreshRequests)}`);

    await banner.locator('[data-intent="i-ready"] [data-action="install-migration-intent"]').click();
    const review = page.locator('dialog.catalog-plan[data-plan-id="plan-mig"]');
    await review.waitFor({ state: 'visible', timeout: 4000 });
    check(installBodies.length === 1 && JSON.stringify(installBodies[0].body) === JSON.stringify({ migration_intent: 'i-ready' })
      && installBodies[0].csrf.length > 0,
      `ux-r2 migration-intents: install must POST only the intent id with X-Vosu-CSRF ${JSON.stringify(installBodies)}`);
    check(await review.locator('.catalog-plan__errors').isVisible(),
      'ux-r2 migration-intents: the plan opens in the ordinary review dialog');
    report.uxR2.migrationIntents = { rows: Object.keys(rows).length, installCalls: installBodies.length };
    await context.close();
  }

  // 8. Duplicate tool IDs (/tools): valid tool, invalid duplicate with same id, and an unparsed
  //    folder literally named "<id>#1" stay rendered side-by-side without key collisions, DOM
  //    replacement on poll, or exposing canonical Settings/Uninstall on the duplicate card.
  {
    let toolsCalls = 0;
    let installedCalls = 0;
    const duplicatePayload = [
      {
        id: 'dup-tool',
        name: 'Dup Tool',
        version: '1.0.0',
        source: 'official',
        status: 'running',
        trusted: true,
        enabled: true,
        has_settings: true,
        fixture: false,
        ui_url: '/tools/dup-tool/',
        requires: [],
        optional: [],
      },
      {
        id: 'dup-tool',
        name: 'Dup Tool Duplicate',
        version: '0.1.0',
        source: 'user',
        status: 'invalid',
        status_detail: 'duplicate tool id dup-tool',
        trusted: false,
        enabled: false,
        has_settings: true,
        fixture: false,
        requires: [],
        optional: [],
      },
      {
        id: 'dup-tool#1',
        name: 'Literal Hash Folder',
        version: null,
        source: 'user',
        status: 'invalid',
        status_detail: 'invalid manifest.toml',
        trusted: false,
        enabled: false,
        has_settings: false,
        fixture: false,
        requires: [],
        optional: [],
      },
    ];
    const { context, page } = await openSpyRouted('/tools', [
      [`${DASHBOARD}/api/tools`, (route) => {
        toolsCalls += 1;
        return route.fulfill({ json: { tools: duplicatePayload } });
      }],
      [`${DASHBOARD}/api/catalog/installed`, (route) => {
        installedCalls += 1;
        return route.fulfill({
          json: {
            packages: [
              { kind: 'tool', id: 'dup-tool', name: 'Dup Tool', version: '1.0.0', source: 'official' },
            ],
          },
        });
      }],
    ]);
    await page.waitForFunction(
      () => document.querySelectorAll('#tools-root > .tool-card').length === 3,
      null, { timeout: 6000 },
    );
    const waitForToolsPoll = async () => {
      const before = toolsCalls;
      await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
      const deadline = Date.now() + 5000;
      while (toolsCalls <= before && Date.now() < deadline) {
        await page.waitForTimeout(50);
      }
      await page.waitForTimeout(100);
      return before;
    };
    const installedDeadline = Date.now() + 5000;
    while (installedCalls < 1 && Date.now() < installedDeadline) {
      await page.waitForTimeout(50);
    }
    await page.waitForTimeout(100);
    // Let the catalog-installed record settle into the canonical signature before snapshotting DOM nodes.
    await waitForToolsPoll();
    const firstRender = await page.evaluate(() => {
      const cards = [...document.querySelectorAll('#tools-root > .tool-card')];
      window.__dupToolCards = cards;
      return cards.map((card) => ({
        id: card.dataset.toolId,
        key: card.dataset.toolKey,
        status: card.dataset.status,
        hasSettings: Boolean(card.querySelector('[data-tool-action="settings"]')),
        error: card.querySelector('.tool-card__error')?.textContent ?? null,
      }));
    });
    // Rows sort by attention first, so look each one up by its key.
    const byKey = Object.fromEntries(firstRender.map((card) => [card.key, card]));
    check(
      firstRender.length === 3
      && byKey['dup-tool']?.id === 'dup-tool' && byKey['dup-tool'].status === 'running' && byKey['dup-tool'].hasSettings
      && byKey['dup-tool#1']?.status === 'invalid' && !byKey['dup-tool#1'].hasSettings
      && byKey['dup-tool#1'].error?.includes('duplicate tool id dup-tool')
      && byKey['dup-tool#1#1']?.id === 'dup-tool#1' && byKey['dup-tool#1#1'].status === 'invalid',
      `ux-r3 duplicate-tools: valid, duplicate, and literal #1 folder cards must render with unique keys and no duplicate Settings ${JSON.stringify(firstRender)}`,
    );

    const callsBefore = await waitForToolsPoll();
    const afterPoll = await page.evaluate(() => {
      const cards = [...document.querySelectorAll('#tools-root > .tool-card')];
      return {
        count: cards.length,
        sameFirst: cards[0] === window.__dupToolCards[0],
        sameSecond: cards[1] === window.__dupToolCards[1],
        sameThird: cards[2] === window.__dupToolCards[2],
      };
    });
    check(
      toolsCalls > callsBefore && afterPoll.count === 3
      && afterPoll.sameFirst && afterPoll.sameSecond && afterPoll.sameThird,
      `ux-r3 duplicate-tools: second poll must keep all cards without replacing DOM nodes ${JSON.stringify({ callsBefore, toolsCalls, afterPoll })}`,
    );

    // Opening Details on the duplicate invalid card must show duplicate details and omit Uninstall.
    await page.locator('#tools-root > .tool-card[data-tool-key="dup-tool#1"] [data-tool-action="details"]').click();
    const detailsDialog = page.locator('dialog.tool-details[open]');
    await detailsDialog.waitFor({ timeout: 5000 });
    const detailsText = await detailsDialog.textContent();
    const dupHasUninstall = await detailsDialog.locator('[data-tool-action="catalog-uninstall"]').count();
    check(
      await detailsDialog.getAttribute('data-tool-key') === 'dup-tool#1'
      && detailsText?.includes('duplicate tool id dup-tool')
      && dupHasUninstall === 0,
      `ux-r3 duplicate-tools: duplicate card Details must show duplicate entry details without Uninstall ${JSON.stringify({ detailsText, dupHasUninstall })}`,
    );
    await detailsDialog.getByRole('button', { name: 'Close details' }).click();

    // Canonical card Details still exposes Uninstall for the catalog-installed tool.
    await page.locator('#tools-root > .tool-card[data-tool-key="dup-tool"] [data-tool-action="details"]').click();
    await detailsDialog.waitFor({ timeout: 5000 });
    const canonHasUninstall = await detailsDialog.locator('[data-tool-action="catalog-uninstall"]').count();
    check(
      await detailsDialog.getAttribute('data-tool-key') === 'dup-tool' && canonHasUninstall === 1,
      `ux-r3 duplicate-tools: canonical card Details must keep Uninstall action (${canonHasUninstall})`,
    );
    await detailsDialog.getByRole('button', { name: 'Close details' }).click();
    report.uxR2.duplicateTools = { toolsCalls, ...afterPoll, dupHasUninstall, canonHasUninstall };
    await context.close();
  }

  // 9. Global plugin attention badge: multiple unparsed local-plugins entries (id: null, state: "failed")
  //    even with identical names must each increment the 04 Plugins attention badge and banner.
  {
    const { context, page } = await openSpyRouted('/', [
      [`${DASHBOARD}/api/plugins`, (route) => route.fulfill({
        json: {
          plugins: [
            { id: null, name: 'broken-local-plugin', runtime: 'process', trust: 'user', state: 'failed' },
            { id: null, name: 'broken-local-plugin', runtime: 'process', trust: 'user', state: 'failed' },
          ],
        },
      })],
      [`${DASHBOARD}/api/catalog/status`, (route) => route.fulfill({
        json: { load_reports: [], pending_restart: [], restart_required: [], disabled: [] },
      })],
    ]);
    await page.waitForFunction(
      () => document.querySelector('[data-attention="plugins"]')?.textContent === '2',
      null, { timeout: 6000 },
    );
    const attention = await page.evaluate(() => ({
      badge: document.querySelector('[data-attention="plugins"]')?.textContent ?? '',
      badgeHidden: document.querySelector('[data-attention="plugins"]')?.hidden ?? true,
      bannerHidden: document.querySelector('#plugin-attention')?.hidden ?? true,
      bannerText: document.querySelector('#plugin-attention')?.textContent ?? '',
    }));
    check(
      attention.badge === '2' && !attention.badgeHidden && !attention.bannerHidden
      && attention.bannerText.includes('2 plugins are halted or failed'),
      `ux-r3 unnamed-plugin-attention: two unnamed failed local-plugins must both count in attention badge & banner ${JSON.stringify(attention)}`,
    );
    report.uxR2.unnamedPluginAttention = attention;
    await context.close();
  }

  // Child runtime controls use the dashboard POSTs, not process-host controls.
  {
    const id = 'test.dashboard.runtime';
    const message = '<img src=x onerror=alert(1)> runtime failed';
    let runtimeState = 'backoff';
    const calls = [];
    const failure = () => ['backoff', 'failed'].includes(runtimeState) ? { code: 'exited', message } : null;
    const { context, page } = await openSpyRouted('/plugins', [
      [`${DASHBOARD}/api/plugins`, (route) => route.fulfill({
        json: { plugins: [{
          id, name: 'Runtime fixture', runtime: 'in-process', trust: 'development',
          state: 'running', runtime_state: runtimeState, runtime_failure: failure(),
        }] },
      })],
      [`${DASHBOARD}/api/plugins/${id}/runtime/*`, (route) => {
        const request = route.request();
        const verb = new URL(request.url()).pathname.split('/').at(-1);
        calls.push([verb, request.method(), Boolean(request.headers()['x-vosu-csrf'])]);
        runtimeState = { stop: 'stopped', start: 'running', restart: 'failed' }[verb];
        return route.fulfill({ json: { runtime_state: runtimeState, runtime_failure: failure() } });
      }],
      [`${DASHBOARD}/api/catalog/status`, (route) => route.fulfill({
        json: { load_reports: [], pending_restart: [], restart_required: [], disabled: [] },
      })],
    ]);
    const row = page.locator(`[data-plugin-id="${id}"]`);
    await row.and(page.locator('[data-state="backoff"]')).waitFor();
    await page.locator('#plugin-attention').waitFor();
    check(await row.locator('.tool-detail').textContent() === message && await row.locator('img').count() === 0,
      'runtime failure must appear as text, not HTML');
    for (const [verb, state] of [['stop', 'stopped'], ['start', 'running'], ['restart', 'failed']]) {
      await rowAction(row, `[data-plugin-action="runtime-${verb}"]`);
      await row.and(page.locator(`[data-state="${state}"]`)).waitFor();
    }
    check(JSON.stringify(calls) === JSON.stringify(['stop', 'start', 'restart'].map((verb) => [verb, 'POST', true])),
      `runtime controls must use the CSRF-protected lifecycle POSTs: ${JSON.stringify(calls)}`);
    await context.close();
  }

  // A protected mutation from a stale tab needs an explicit reload, never a retry.
  {
    let imports = 0;
    const { context, page } = await openSpyRouted('/', [
      [`${DASHBOARD}/api/counters/import?*`, (route) => {
        imports += 1;
        return imports === 1
          ? route.fulfill({ status: 403, body: 'Not Found' })
          : route.fulfill({ status: 403, json: { error: 'csrf_token_stale' } });
      }],
    ]);
    try {
      const upload = page.locator('input[type="file"][accept*=".zip"]');
      const archive = { name: 'overlay.zip', mimeType: 'application/zip', buffer: Buffer.from('test archive') };
      const toast = page.locator('#toast');
      const reload = toast.getByRole('button', { name: 'Reload', exact: true });
      await upload.setInputFiles(archive);
      await toast.getByText('Unexpected response from vosu (403)', { exact: false }).waitFor({ timeout: 5000 });
      check(!await reload.isVisible(), 'ux-r2 stale tab: unrelated 403 must not offer Reload');

      await upload.setInputFiles(archive);
      await toast.getByText('vosu restarted since this page loaded. Reload the page to continue.', { exact: true }).waitFor({ timeout: 5000 });
      check(await reload.isVisible(), 'ux-r2 stale tab: stale token must offer Reload');
      await Promise.all([page.waitForNavigation({ waitUntil: 'domcontentloaded', timeout: 5000 }), reload.click()]);
      check(imports === 2, `ux-r2 stale tab: reloading must not replay the rejected import, got ${imports} requests`);
      report.uxR2.stalePage = { imports };
    } finally {
      await context.close();
    }
  }
}
