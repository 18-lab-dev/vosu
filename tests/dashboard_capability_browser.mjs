// ADR 0028 Playwright coverage (invoked from tests/dashboard_browser.mjs):
// the "Memory reading permission needed" banner's Grant permission action.
// The setup route is mocked: a browser test cannot answer a polkit prompt.
// - a CSRF POST to /api/setup/capabilities, with a busy label while waiting
// - a blocked or cancelled grant reports why and leaves the banner actionable
// - a restarting grant reloads the page once the restarted daemon reports no
//   warning, and the banner is gone

const WARNING = 'CAP_SYS_PTRACE is not effective; memory reads may fail. Install this build\'s required capabilities with `vosu --setup`.';

export async function runCapabilityGrantChecks({ browser, watchBrowser, diagnostics, failures, check, report, DASHBOARD }) {
  async function openGrant(answer) {
    const state = { warning: WARNING, posts: [] };
    const context = await browser.newContext({ viewport: { width: 1280, height: 900 } });
    watchBrowser(context, diagnostics);
    const page = await context.newPage();
    page.on('pageerror', (error) => failures.push(`capability grant: page error ${error.message}`));
    await page.route(`${DASHBOARD}/api/dashboard/status`, (route) => route.fulfill({
      json: { available: true, connections: {}, instances: [], ...(state.warning ? { capability_warning: state.warning } : {}) },
    }));
    await page.route(`${DASHBOARD}/api/setup/capabilities`, async (route) => {
      state.posts.push({ method: route.request().method(), headers: route.request().headers() });
      await route.fulfill({ json: await answer(state) });
    });
    await page.goto(`${DASHBOARD}/`, { waitUntil: 'domcontentloaded' });
    const grant = page.locator('#capability-warning [data-action="grant-capabilities"]');
    await grant.waitFor({ state: 'visible', timeout: 6000 });
    return { context, page, grant, state };
  }
  const toast = (page, needle) => page.waitForFunction(
    (text) => document.querySelector('#toast .toast__message')?.textContent?.includes(text),
    needle,
    { timeout: 6000 },
  ).then(() => true, () => false);
  report.capabilityGrant = {};

  // A blocked grant: setup succeeded but this process cannot gain it.
  {
    const blocked = 'vosu runs with no_new_privs (a sandbox or a service manager\'s NoNewPrivileges= setting), so the kernel ignores the executable\'s capabilities; start vosu outside it';
    let release;
    const answered = new Promise((resolve) => { release = resolve; });
    const { context, page, grant, state } = await openGrant(async () => {
      await answered;
      return { status: 'blocked', message: blocked, report: 'Applied cap_sys_ptrace=ep to "/opt/vosu/vosu".' };
    });
    await grant.click();
    const waiting = await page.waitForFunction(
      () => document.querySelector('[data-action="grant-capabilities"]')?.textContent === 'Waiting for authentication…',
      null,
      { timeout: 6000 },
    ).then(() => true, () => false);
    check(waiting && await grant.isDisabled(), 'capability grant: the button must show it waits for authentication');
    release();
    check(await toast(page, `Permission granted, but ${blocked}.`), 'capability grant: a blocked grant must say why');
    check(state.posts.length === 1 && state.posts[0].method === 'POST' && state.posts[0].headers['x-vosu-csrf'],
      `capability grant: one CSRF POST expected ${JSON.stringify(state.posts.map((post) => post.method))}`);
    check(await grant.isEnabled() && await grant.textContent() === 'Grant permission' && await page.locator('#capability-warning').isVisible(),
      'capability grant: a blocked grant must leave the banner actionable');
    await context.close();
  }

  // A cancelled authentication prompt.
  {
    const { context, page, grant } = await openGrant(async () => ({ error: 'setup authentication was cancelled; no setup changes were made' }));
    await grant.click();
    check(await toast(page, 'Could not grant permission: '), 'capability grant: a cancelled prompt must be reported');
    check(await toast(page, 'cancelled'), 'capability grant: the report must carry the setup error');
    check(await grant.isEnabled(), 'capability grant: a cancelled prompt must re-enable the button');
    await context.close();
  }

  // A grant applied by an in-place restart: the page reloads into a clean state.
  {
    const { context, page, grant, state } = await openGrant(async (current) => {
      setTimeout(() => { current.warning = ''; }, 800);
      return { status: 'restarting', message: 'vosu is restarting in place to use the new permissions; overlays reconnect on their own', report: '' };
    });
    const reloaded = page.waitForEvent('load', { timeout: 15000 }).then(() => true, () => false);
    await grant.click();
    const restarting = await page.waitForFunction(
      () => document.querySelector('[data-action="grant-capabilities"]')?.textContent === 'Restarting vosu…',
      null,
      { timeout: 6000 },
    ).then(() => true, () => false);
    check(restarting, 'capability grant: the button must show the restart');
    check(await reloaded, 'capability grant: the page must reload after the restart');
    const cleared = await page.waitForFunction(() => document.querySelector('#capability-warning')?.hidden === true, null, { timeout: 6000 })
      .then(() => true, () => false);
    check(cleared, 'capability grant: the banner must be gone after the restart');
    report.capabilityGrant.restartPosts = state.posts.length;
    await context.close();
  }
}
