// Dashboard at scale (invoked from tests/dashboard_browser.mjs; see
// docs/architecture/dashboard-ux.md):
// - Tools with 120 mocked tools: List view by default, chip counts, the
//   Needs attention filter and attention-first order, search with the
//   "Showing n of m" summary, polling that rebuilds only a changed row, and
//   the Grid/List choice surviving a reload.
// - Plugins with 60 mocked plugins: the attention strip and tab badge list
//   failed and approval-required plugins, "Show them" applies the page's
//   filter, the ⋯ menu works from the keyboard and returns focus, and a
//   row's › opens its Details drawer. A plugin used by 34 packages shows
//   only counts on its row and lists them by kind in a scrolling drawer; a
//   missing requirement stays visible on its row.
// - Overlays: List view never loads a live preview; Grid loads them as they
//   come into view; the view is remembered; pinning fills the Pinned chip.

const STATUSES = ['running', 'running', 'running', 'disabled', 'untrusted', 'invalid', 'blocked'];

function tool(index) {
  const status = STATUSES[index % STATUSES.length];
  return {
    id: `scale-tool-${String(index).padStart(3, '0')}`,
    name: `${index % 2 ? 'Alpha' : 'Beta'} tool ${index}`,
    version: '1.0.0',
    source: index % 3 ? 'user' : 'dev',
    status,
    status_detail: status === 'invalid' ? 'manifest.toml: missing name' : status === 'blocked' ? 'Requires action:example.run' : null,
    trusted: status !== 'untrusted',
    enabled: status !== 'disabled',
    fixture: false,
    update_available: index === 2,
    ui_url: status === 'running' ? `/tools/scale-tool-${index}/` : null,
    has_settings: index % 4 === 0,
    requires: [],
    optional: [],
  };
}

// 34 users across every kind, as a bundled game plugin has: 9 plugins (the
// other scale rows), 9 tools and 16 overlays, every fourth optional.
const MANY_USERS = [
  ...Array.from({ length: 9 }, (_, index) => ({ kind: 'plugin', id: `scale.plugin${index + 2}`, name: `Scale plugin ${index + 2}` })),
  ...Array.from({ length: 9 }, (_, index) => ({ kind: 'tool', id: `scale-tool-${index}`, name: `Scale tool ${index}` })),
  ...Array.from({ length: 16 }, (_, index) => ({ kind: 'overlay', id: `scale-overlay-${index}`, name: `Scale overlay ${index}` })),
].map((user, index) => ({ ...user, optional: index % 4 === 3 }));

function plugin(index) {
  const state = index % 15 === 0 ? 'failed' : index % 11 === 0 ? 'approval_required' : index % 7 === 0 ? 'stopped' : 'running';
  return {
    id: `scale.plugin${index}`,
    name: `Scale plugin ${index}`,
    version: '0.1.0',
    runtime: 'process',
    trust: 'user',
    state,
    generation: 1,
    approved: state !== 'approval_required',
    approval_revocable: state !== 'approval_required',
    has_settings: true,
    detail: state === 'failed' ? 'stage library (load_failed): file too short' : null,
    reason: state === 'failed' ? 'library' : null,
    approval: state === 'approval_required' ? { manifest_sha256: 'a'.repeat(64), library_sha256: 'b'.repeat(64) } : null,
    provenance: { kind: 'development', path: `/home/user/local-plugins/plugin${index}` },
    provides: [],
    requires: [],
    optional: [],
    used_by: index === 1 ? MANY_USERS : [],
    dependencies: index === 2 ? [
      { plugin_id: 'scale.plugin1', name: 'Scale plugin 1', optional: false, satisfied: true, capabilities: ['field:scale.one'] },
      { plugin_id: null, name: 'field:scale.absent', optional: false, satisfied: false, capabilities: ['field:scale.absent'] },
    ] : [],
  };
}

const ATTENTION_TOOL = (view) => ['invalid', 'untrusted', 'blocked'].includes(view.status) || view.update_available;

export async function runScaleChecks({ browser, watchBrowser, diagnostics, failures, check, report, DASHBOARD, evidence = null }) {
  report.scale = {};
  async function openPage(path, { routes = [], storage = [], initScript } = {}) {
    const context = await browser.newContext({
      viewport: { width: 1280, height: 800 },
      storageState: { cookies: [], origins: [{ origin: DASHBOARD, localStorage: storage }] },
    });
    watchBrowser(context, diagnostics);
    const page = await context.newPage();
    page.on('pageerror', (error) => failures.push(`scale ${path}: page error ${error.message}`));
    if (initScript) await page.addInitScript(initScript);
    for (const [url, handler] of routes) await page.route(url, handler);
    await page.goto(DASHBOARD + path, { waitUntil: 'domcontentloaded' });
    return { context, page };
  }

  // Tools: 120 rows.
  {
    let tools = Array.from({ length: 120 }, (_, index) => tool(index));
    let calls = 0;
    const { context, page } = await openPage('/tools', {
      routes: [
        [`${DASHBOARD}/api/tools`, (route) => { calls += 1; return route.fulfill({ json: { tools } }); }],
        [`${DASHBOARD}/api/catalog/installed`, (route) => route.fulfill({ json: { packages: [] } })],
      ],
    });
    const started = Date.now();
    await page.waitForFunction(() => document.querySelectorAll('#tools-root > .tool-card').length === 120, null, { timeout: 10000 });
    const renderMs = Date.now() - started;
    const attention = tools.filter(ATTENTION_TOOL).length;
    const view = await page.evaluate(() => ({
      view: document.querySelector('#tools-root').dataset.view,
      chips: Object.fromEntries([...document.querySelectorAll('[data-list="tools"] .list-chip')]
        .map((chip) => [chip.dataset.filter, chip.querySelector('.list-chip__count').textContent])),
      firstAttention: [...document.querySelectorAll('#tools-root > .tool-card')].slice(0, 3).map((card) => card.dataset.attention),
    }));
    check(view.view === 'list', `scale tools: List is the default view ${JSON.stringify(view)}`);
    check(view.chips.all === '120' && view.chips.attention === String(attention),
      `scale tools: chips count all and attention (${attention}) ${JSON.stringify(view.chips)}`);
    check(view.firstAttention.every((value) => value === 'true'), `scale tools: attention rows sort first ${JSON.stringify(view.firstAttention)}`);

    await page.locator('[data-list="tools"] .list-chip[data-filter="attention"]').click();
    const filtered = await page.evaluate(() => ({
      visible: [...document.querySelectorAll('#tools-root > .tool-card')].filter((card) => !card.hidden).length,
      healthyVisible: [...document.querySelectorAll('#tools-root > .tool-card[data-attention="false"]')].filter((card) => !card.hidden).length,
      pressed: document.querySelector('[data-list="tools"] .list-chip[data-filter="attention"]').getAttribute('aria-pressed'),
      summary: document.querySelector('[data-list="tools"] .list-summary').textContent,
    }));
    check(filtered.visible === attention && filtered.healthyVisible === 0 && filtered.pressed === 'true'
      && filtered.summary === `Showing ${attention} of 120 tools`, `scale tools: Needs attention filter ${JSON.stringify(filtered)}`);
    await page.locator('[data-list="tools"] .list-chip[data-filter="all"]').click();
    await page.locator('#counter-search').fill('alpha 11');
    const searched = await page.evaluate(() => [...document.querySelectorAll('#tools-root > .tool-card')].filter((card) => !card.hidden)
      .map((card) => card.dataset.toolId));
    check(searched.length === 6 && searched.includes('scale-tool-011'), `scale tools: search narrows to every "Alpha tool 11*" ${JSON.stringify(searched)}`);
    await page.locator('#counter-search').fill('');

    // An unchanged poll keeps every node; a changed tool replaces only its own.
    await page.evaluate(() => { window.__scaleRows = new Map([...document.querySelectorAll('#tools-root > .tool-card')].map((card) => [card.dataset.toolKey, card])); });
    const poll = async () => {
      const before = calls;
      await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
      const deadline = Date.now() + 5000;
      while (calls <= before && Date.now() < deadline) await page.waitForTimeout(50);
      await page.waitForTimeout(150);
    };
    await poll();
    tools = tools.map((view) => (view.id === 'scale-tool-000' ? { ...view, status: 'disabled', enabled: false, ui_url: null } : view));
    await poll();
    const kept = await page.evaluate(() => {
      let replaced = [];
      for (const card of document.querySelectorAll('#tools-root > .tool-card')) {
        if (window.__scaleRows.get(card.dataset.toolKey) !== card) replaced.push(card.dataset.toolKey);
      }
      return replaced;
    });
    check(kept.length === 1 && kept[0] === 'scale-tool-000', `scale tools: polling replaces only the changed row ${JSON.stringify(kept)}`);

    await page.locator('[data-list="tools"] .list-view [data-view="grid"]').click();
    await page.reload({ waitUntil: 'domcontentloaded' });
    await page.waitForFunction(() => document.querySelectorAll('#tools-root > .tool-card').length === 120, null, { timeout: 10000 });
    const remembered = await page.evaluate(() => ({
      view: document.querySelector('#tools-root').dataset.view,
      pressed: document.querySelector('[data-list="tools"] .list-view [data-view="grid"]').getAttribute('aria-pressed'),
    }));
    check(remembered.view === 'grid' && remembered.pressed === 'true', `scale tools: the Grid choice survives a reload ${JSON.stringify(remembered)}`);
    report.scale.tools = { rows: 120, renderMs, attention, polls: calls };
    await context.close();
  }

  // Plugins: 60 rows, the attention strip and menus.
  {
    const plugins = Array.from({ length: 60 }, (_, index) => plugin(index + 1));
    const needing = plugins.filter((item) => ['failed', 'approval_required'].includes(item.state));
    const { context, page } = await openPage('/plugins', {
      routes: [
        [`${DASHBOARD}/api/plugins`, (route) => route.fulfill({ json: { plugins } })],
        [`${DASHBOARD}/api/catalog/installed`, (route) => route.fulfill({ json: { packages: [] } })],
        [`${DASHBOARD}/api/catalog/status`, (route) => route.fulfill({ json: { load_reports: [], pending_restart: [], restart_required: [], disabled: [] } })],
      ],
    });
    await page.waitForFunction(() => document.querySelectorAll('section.plugins .plugin-list > .plugin-row').length >= 60, null, { timeout: 10000 });
    await page.locator('#plugin-attention').waitFor({ timeout: 6000 });
    const strip = await page.evaluate((count) => ({
      shown: !document.querySelector('#attention').hidden,
      count: document.querySelector('#attention .attention__count').textContent,
      text: document.querySelector('#plugin-attention').textContent,
      badge: document.querySelector('[data-attention="plugins"]').textContent,
      first: [...document.querySelectorAll('section.plugins > .plugin-list > .plugin-row')].slice(0, count).map((row) => row.dataset.state),
    }), needing.length);
    const approvals = needing.filter((item) => item.state === 'approval_required').length;
    // Other rows (the live daemon's own tools) may share the strip.
    check(strip.shown && Number(strip.count) >= 1 && strip.badge === String(needing.length)
      && strip.text.includes(`${approvals} waiting for approval, ${needing.length - approvals} need review`),
      `scale plugins: the attention strip lists failed and approval-required plugins ${JSON.stringify(strip)}`);
    check(strip.first.every((state) => ['failed', 'approval_required'].includes(state)), `scale plugins: attention rows sort first ${JSON.stringify(strip.first)}`);
    await page.locator('#plugin-attention a').click();
    const shown = await page.evaluate(() => ({
      pressed: document.querySelector('[data-list="plugins"] .list-chip[data-filter="attention"]').getAttribute('aria-pressed'),
      visible: [...document.querySelectorAll('section.plugins .plugin-row')].filter((row) => !row.hidden).map((row) => row.dataset.state),
      url: window.location.pathname,
    }));
    check(shown.url === '/plugins' && shown.pressed === 'true' && shown.visible.length === needing.length
      && shown.visible.every((state) => ['failed', 'approval_required'].includes(state)),
      `scale plugins: "Show them" applies the Needs attention filter in place ${JSON.stringify(shown)}`);

    // The ⋯ menu from the keyboard: Enter opens it on its first item, arrows
    // move, Escape closes it and focus returns to the toggle.
    const row = page.locator('[data-plugin-id="scale.plugin1"]');
    await page.locator('[data-list="plugins"] .list-chip[data-filter="all"]').click();
    const toggle = row.locator('[aria-haspopup="menu"]');
    await toggle.focus();
    await page.keyboard.press('Enter');
    await page.waitForFunction(() => document.activeElement?.getAttribute('role') === 'menuitem', null, { timeout: 3000 }).catch(() => {});
    const opened = await page.evaluate(() => ({ role: document.activeElement?.getAttribute('role'), text: document.activeElement?.textContent }));
    await page.keyboard.press('ArrowDown');
    const moved = await page.evaluate(() => document.activeElement?.textContent);
    await page.keyboard.press('Escape');
    const closed = await page.evaluate(() => ({
      open: Boolean(document.querySelector('.card-menu:popover-open')),
      focus: document.activeElement?.getAttribute('aria-haspopup'),
    }));
    check(opened.role === 'menuitem' && moved !== opened.text && !closed.open && closed.focus === 'menu',
      `scale plugins: the row menu works from the keyboard ${JSON.stringify({ opened, moved, closed })}`);

    // › opens the Details drawer; Escape closes it and focus returns to ›.
    const expand = row.locator('.plugin-row__expand');
    await expand.click();
    const details = page.getByRole('dialog', { name: 'Scale plugin 1' });
    await details.waitFor({ timeout: 3000 });
    check((await details.textContent()).includes('/home/user/local-plugins/plugin1'), 'scale plugins: Details shows the row provenance');
    await page.keyboard.press('Escape');
    await page.waitForFunction(() => !document.querySelector('dialog.v-drawer'), null, { timeout: 3000 }).catch(() => {});
    check(await details.count() === 0 && await expand.evaluate((control) => control === document.activeElement),
      'scale plugins: Escape closes Details and returns focus to ›');

    // Many users: counts on the row, every user in the drawer by kind.
    const summary = row.locator('.package-dependencies__open');
    check(await summary.locator('.package-dependencies__text').textContent() === 'Used by 34 (9 plugins, 9 tools, 16 overlays)',
      `scale plugins: a widely used plugin shows counts only, got ${JSON.stringify(await summary.textContent())}`);
    check(await row.locator('.package-dependencies a').count() === 0, 'scale plugins: the row lists no user inline');
    await summary.click();
    await details.waitFor({ timeout: 3000 });
    const drawer = await details.evaluate((dialog) => {
      const body = dialog.querySelector('.v-drawer__body');
      const groups = [...dialog.querySelectorAll('[data-section="used-by"] .dep-group')];
      return {
        labelled: dialog.getAttribute('aria-labelledby') && document.getElementById(dialog.getAttribute('aria-labelledby'))?.textContent,
        groups: groups.map((group) => [group.dataset.kind, group.querySelectorAll('.dep-user').length]),
        titles: groups.map((group) => group.querySelector('.dep-group__title').textContent),
        optional: dialog.querySelectorAll('.dep-user[data-optional="true"] .dep-user__optional').length,
        links: [...dialog.querySelectorAll('.dep-user a')].slice(0, 1).map((link) => link.getAttribute('href')),
        scrolls: body.scrollHeight > body.clientHeight && getComputedStyle(body).overflowY === 'auto',
        fits: dialog.getBoundingClientRect().right <= window.innerWidth && dialog.scrollWidth <= dialog.clientWidth,
        focus: document.activeElement?.getAttribute('aria-label'),
      };
    });
    check(drawer.labelled === 'Scale plugin 1' && JSON.stringify(drawer.groups) === '[["plugin",9],["tool",9],["overlay",16]]'
      && JSON.stringify(drawer.titles) === '["Plugins9","Tools9","Overlays16"]' && drawer.optional === 8
      && drawer.links[0] === '/plugins?focus=scale.plugin2' && drawer.scrolls && drawer.fits && drawer.focus === 'Close details',
      `scale plugins: the drawer groups 34 users by kind and scrolls inside ${JSON.stringify(drawer)}`);
    if (evidence) await page.screenshot({ path: `${evidence}/scale-plugins-used-by-drawer.png` });
    // A user on this page: the drawer closes and focus moves to its row.
    await details.getByRole('link', { name: 'Scale plugin 3', exact: true }).click();
    await page.waitForFunction(() => !document.querySelector('dialog.v-drawer'), null, { timeout: 3000 }).catch(() => {});
    const revealed = await page.evaluate(() => ({
      open: Boolean(document.querySelector('dialog[open]')),
      focus: document.activeElement?.dataset.pluginId,
      path: window.location.pathname,
    }));
    check(!revealed.open && revealed.focus === 'scale.plugin3' && revealed.path === '/plugins',
      `scale plugins: a same-page user link closes the drawer and focuses its row ${JSON.stringify(revealed)}`);

    // A missing requirement is a warning on the row, not only in the drawer.
    const problem = page.locator('[data-plugin-id="scale.plugin2"] .package-dependencies__problem');
    check(await problem.isVisible() && await problem.getAttribute('data-state') === 'missing'
      && (await problem.textContent()) === 'Missing: field:scale.absent', 'scale plugins: a missing requirement shows on its row');

    // Publish the final state before Start replies, as a real daemon can.
    let releaseStart;
    const startGate = new Promise((resolve) => { releaseStart = resolve; });
    const started = page.locator('[data-plugin-id="scale.plugin7"]');
    await page.route(`${DASHBOARD}/api/plugins/scale.plugin7/restart`, async (route) => {
      plugins[6] = { ...plugins[6], state: 'running', generation: 2 };
      // This second row proves the poll rendered the final payload mid-action.
      plugins[0] = { ...plugins[0], state: 'stopped' };
      await startGate;
      return route.fulfill({ json: plugins[6] });
    });
    await started.getByRole('button', { name: 'Start Scale plugin 7' }).click();
    try {
      await row.and(page.locator('[data-state="stopped"]')).waitFor({ timeout: 8000 });
      check(await started.getAttribute('data-state') === 'stopped', 'scale plugins: a poll keeps the pending Start row in place');
    } finally {
      releaseStart();
    }
    const running = started.getByText('Running', { exact: true });
    await running.waitFor({ timeout: 3000 }).catch(() => {});
    check(await running.isVisible(), 'scale plugins: Start renders the final state even when the last poll already saw it');
    report.scale.plugins = { rows: plugins.length, attention: needing.length };
    await context.close();
  }

  // The catalog can finish before the first successful, empty plugin list.
  {
    const { context, page } = await openPage('/plugins', {
      initScript: () => {
        const fetch = window.fetch.bind(window);
        const gate = new Promise((resolve) => { window.releasePluginRead = resolve; });
        window.fetch = async (url, options) => {
          // Delay the request itself so network idle can settle catalog startup.
          if (url === '/api/plugins') await gate;
          return fetch(url, options);
        };
      },
      routes: [
        [`${DASHBOARD}/api/plugins`, (route) => route.fulfill({ json: { plugins: [] } })],
        [`${DASHBOARD}/api/catalog/installed`, (route) => route.fulfill({ json: { packages: [] } })],
        [`${DASHBOARD}/api/catalog/status`, (route) => route.fulfill({ json: { load_reports: [], pending_restart: [] } })],
        [`${DASHBOARD}/api/catalog/entries`, (route) => route.fulfill({ json: { fetched: true, entries: [] } })],
        [`${DASHBOARD}/api/catalog/sources`, (route) => route.fulfill({ json: { sources: [] } })],
      ],
    });
    const status = page.locator('section.plugins > .tools-loading');
    await status.waitFor({ timeout: 6000 });
    await page.waitForLoadState('networkidle', { timeout: 6000 });
    check(await status.textContent() === 'Reading plugins…', 'scale plugins: shows loading while the first plugin read is held');
    await page.evaluate(() => window.releasePluginRead());
    await page.locator('section.plugins:not([aria-busy])').waitFor({ timeout: 6000 });
    const text = await status.textContent();
    check(text.startsWith('No plugins installed.'), `scale plugins: the first empty list replaces the loading state, got ${JSON.stringify(text)}`);
    await context.close();
  }

  // Overlays: lazy previews and the remembered view.
  {
    const { context, page } = await openPage('/', { storage: [{ name: 'vosu.view.overlays.v1', value: 'list' }] });
    await page.locator('#counter-results > .counter-card').first().waitFor({ timeout: 8000 });
    const list = await page.evaluate(() => ({
      view: document.querySelector('#counter-results').dataset.view,
      frames: document.querySelectorAll('.preview-stage iframe').length,
      loaded: document.querySelectorAll('.preview-stage iframe[src]').length,
    }));
    check(list.view === 'list' && list.frames >= 6 && list.loaded === 0, `scale overlays: List view loads no live preview ${JSON.stringify(list)}`);
    await page.locator('[data-list="overlays"] .list-view [data-view="grid"]').click();
    await page.waitForFunction(() => document.querySelectorAll('.preview-stage iframe[src]').length > 0, null, { timeout: 5000 }).catch(() => {});
    const grid = await page.evaluate(() => document.querySelectorAll('.preview-stage iframe[src]').length);
    check(grid > 0, 'scale overlays: Grid loads previews as they come into view');
    await page.locator('#counter-results > .counter-card').first().locator('[data-action="toggle-pin"]').click();
    await page.locator('[data-list="overlays"] .list-chip[data-filter="pinned"]').click();
    const pinned = await page.evaluate(() => ({
      count: document.querySelector('[data-list="overlays"] .list-chip[data-filter="pinned"] .list-chip__count').textContent,
      visible: [...document.querySelectorAll('#counter-results > .counter-card')].filter((card) => !card.hidden).length,
    }));
    check(pinned.count === '1' && pinned.visible === 1, `scale overlays: the Pinned chip ${JSON.stringify(pinned)}`);
    await page.reload({ waitUntil: 'domcontentloaded' });
    await page.locator('#counter-results > .counter-card').first().waitFor({ timeout: 8000 });
    check(await page.evaluate(() => document.querySelector('#counter-results').dataset.view) === 'grid', 'scale overlays: the Grid choice survives a reload');
    report.scale.overlays = { ...list, gridLoaded: grid };
    await context.close();
  }

  // The community listing sends status classes, not catalog-v2 state attributes.
  {
    const { context, page } = await openPage('/available', {
      routes: [
        [`${DASHBOARD}/api/counters/search/?source=available`, (route) => route.fulfill({
          contentType: 'text/html',
          body: `
            <article class="counter-card is-updatable"><h2>Outdated overlay</h2></article>
            <article class="counter-card is-installed"><h2>Up-to-date overlay</h2></article>
            <article class="counter-card"><h2>New overlay</h2></article>
          `,
        })],
        [`${DASHBOARD}/api/catalog/entries`, (route) => route.fulfill({ json: { fetched: true, entries: [] } })],
        [`${DASHBOARD}/api/catalog/sources`, (route) => route.fulfill({ json: { sources: [] } })],
      ],
    });
    const cards = page.locator('#counter-results > .counter-card');
    await cards.last().waitFor({ timeout: 8000 });
    for (const [filter, name] of [
      ['update', 'Outdated overlay'], ['installed', 'Up-to-date overlay'], ['install', 'New overlay'],
    ]) {
      const chip = page.locator(`[data-list="available"] .list-chip[data-filter="${filter}"]`);
      const count = await chip.locator('.list-chip__count').textContent();
      await chip.click();
      const shown = await page.locator('#counter-results > .counter-card:not([hidden]) h2').allTextContents();
      check(count === '1' && shown.length === 1 && shown[0] === name,
        `scale available: ${filter} counts and shows ${name}; got ${count}, ${JSON.stringify(shown)}`);
    }
    await context.close();
  }
}
