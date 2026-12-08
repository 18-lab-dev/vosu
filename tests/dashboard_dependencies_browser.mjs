// Plugin dependencies on the dashboard (invoked from tests/dashboard_browser.mjs
// against tests/dashboard_smoke.py's daemon; docs/v2/catalog-v2.md
// "Dashboard dependencies"):
// - Tools and overlays: one summary line names a single provider or counts
//   them; a missing requirement stays visible on the card as a warning.
// - Plugins: Used by counts users by kind on the row; the drawer groups them
//   with counts, marks optional users and links each one.
// - The drawer (summary button or ›) is a labelled modal dialog: it focuses
//   its close button, Escape closes it and focus returns to the opener. A
//   link to an item on the same page closes it and focuses that row; any
//   other link navigates there.

// The drawer leaves the document in its close event, after which focus has
// moved (to the opener, or to the row a same-page link named).
async function drawerClosed(page) {
  await page.waitForFunction(() => !document.querySelector('dialog.v-drawer'), null, { timeout: 3000 }).catch(() => {});
}

async function closeWithEscape(page) {
  await page.keyboard.press('Escape');
  await drawerClosed(page);
}

export async function runDependencyChecks({ open, check, evidence }) {
  for (const theme of ['dark', 'light']) {
    const { context, page } = await open('/tools', { theme, width: 1440, height: 1080 });
    await page.waitForSelector('#tools-root > .tool-card');
    const summary = (id) => page.locator(`#tools-root > [data-tool-id="${id}"] .package-dependencies`);
    check(await summary('fixture-v2').locator('.package-dependencies__text').textContent() === 'Requires API v1 fixture',
      `${theme}: tool card names its one required plugin`);
    check(await summary('fixture-v2').locator('a').count() === 0, `${theme}: tool card lists no dependency inline`);
    check(await summary('fixture-v2-two').count() === 0, `${theme}: a tool that needs no plugin has no dependency line`);
    const missing = summary('fixture-v2-blocked').locator('.package-dependencies__problem');
    check(await missing.isVisible() && await missing.getAttribute('data-state') === 'missing'
      && await missing.textContent() === 'Missing: action:test.api.fixture.missing',
      `${theme}: a missing capability stays visible on the card, distinct from a disabled plugin`);
    check(await summary('fixture-v2-blocked').locator('.package-dependencies__text').textContent() === 'Requires 2',
      `${theme}: the blocked tool counts its requirements`);

    const opener = summary('fixture-v2-blocked').locator('.package-dependencies__open');
    await opener.click();
    const drawer = page.getByRole('dialog', { name: 'fixture-v2-blocked' });
    await drawer.waitFor({ timeout: 3000 });
    const requires = drawer.locator('[data-section="requires"]');
    const absent = requires.locator('.dep-item[data-state="missing"]');
    check(await absent.locator('.dep-item__name').textContent() === 'action:test.api.fixture.missing'
      && await absent.locator('.dep-item__state').textContent() === 'Missing', `${theme}: the drawer lists the missing requirement`);
    const provider = requires.locator('.dep-item[data-state="running"]');
    check(await provider.getByRole('link', { name: 'API v1 fixture', exact: true }).getAttribute('href') === '/plugins?focus=test.api.fixture'
      && await provider.locator('.dep-item__id').textContent() === 'test.api.fixture'
      && await provider.locator('.dep-item__state').textContent() === 'Running'
      && await provider.locator('.dep-item__caps').evaluate((disclosure) => !disclosure.open),
      `${theme}: the drawer links the running provider and folds its capabilities`);
    check(await page.evaluate(() => document.activeElement?.getAttribute('aria-label')) === 'Close details',
      `${theme}: the drawer focuses its close button`);
    await page.screenshot({ path: `${evidence}/tool-dependencies-drawer-${theme}.png` });
    await closeWithEscape(page);
    check(await drawer.count() === 0 && await opener.evaluate((control) => control === document.activeElement),
      `${theme}: Escape closes the drawer and returns focus to its opener`);
    await context.close();
  }

  for (const theme of ['dark', 'light']) {
    const { context, page } = await open('/plugins', { theme, width: 1440, height: 1080 });
    await page.waitForSelector('#plugins-root section.plugins .plugin-row[data-plugin-id="test.api.fixture"]');
    const fixture = page.locator('.plugin-row[data-plugin-id="test.api.fixture"]');
    const usedBy = fixture.locator('.package-dependencies__open');
    check(await usedBy.locator('.package-dependencies__text').textContent() === 'Used by 3 (2 tools, 1 overlay)',
      `${theme}: the plugin counts its users by kind, got ${JSON.stringify(await usedBy.textContent())}`);
    check(await fixture.locator('.package-dependencies a').count() === 0, `${theme}: the plugin row lists no user inline`);
    await usedBy.click();
    const details = page.getByRole('dialog', { name: 'API v1 fixture' });
    await details.waitFor({ timeout: 3000 });
    const users = details.locator('[data-section="used-by"]');
    check(await users.locator('.dep-section__title .dep-section__count').textContent() === '3'
      && await users.locator('.dep-group[data-kind="tool"] .dep-group__title').textContent() === 'Tools2'
      && await users.locator('.dep-group[data-kind="overlay"] .dep-group__title').textContent() === 'Overlays1',
      `${theme}: the drawer groups the plugin's users by kind with counts`);
    check(await users.getByRole('link', { name: 'M3 browser fixture', exact: true }).getAttribute('href') === '/tools?focus=fixture-v2',
      `${theme}: a tool user links to its card`);
    const optional = users.locator('.dep-user[data-optional="true"]');
    check(await optional.count() === 1 && await optional.getByRole('link').textContent() === 'Overlay 0'
      && await optional.locator('.dep-user__optional').textContent() === 'Optional', `${theme}: optional users are marked`);
    await page.screenshot({ path: `${evidence}/plugin-used-by-drawer-${theme}.png` });
    await closeWithEscape(page);
    check(await usedBy.evaluate((control) => control === document.activeElement), `${theme}: Escape returns focus to the summary`);
    if (theme === 'light') {
      await context.close();
      continue;
    }

    // Same page: a plugin user link closes the drawer and focuses that row.
    await page.locator('details.plugins-bundled summary').click();
    const osu = page.locator('.plugin-row[data-plugin-id="vosu.osu"]');
    await osu.locator('.package-dependencies__open').click();
    const osuDetails = page.getByRole('dialog', { name: 'osu!' });
    await osuDetails.waitFor({ timeout: 3000 });
    const adapter = osuDetails.locator('.dep-group[data-kind="plugin"] a').first();
    const adapterId = await adapter.getAttribute('data-package-id');
    await adapter.click();
    await drawerClosed(page);
    check(adapterId && await page.evaluate(() => document.activeElement?.dataset.pluginId) === adapterId
      && new URL(page.url()).pathname === '/plugins', `a same-page user link focuses ${adapterId} without leaving /plugins`);

    // Another page: the link navigates there and focuses the card.
    await usedBy.click();
    await details.getByRole('link', { name: 'Overlay 0', exact: true }).click();
    await page.waitForURL('**/?focus=fixture-overlay');
    const overlay = page.locator('[data-overlay-package="fixture-overlay"]');
    await overlay.waitFor();
    const overlayOpener = overlay.locator('[data-action="overlay-dependencies"]');
    check(await overlayOpener.locator('.package-dependencies__text').textContent() === 'Requires osu! · Optional API v1 fixture',
      'the overlay summarizes its required bundled and optional installed plugin');
    check(await overlay.evaluate((card) => card === document.activeElement), 'an overlay user link focuses the named card');
    await page.screenshot({ path: `${evidence}/overlays-dependencies.png` });
    await overlayOpener.click();
    const overlayDetails = page.getByRole('dialog', { name: 'Overlay 0' });
    await overlayDetails.waitFor({ timeout: 3000 });
    check(await overlayDetails.locator('[data-section="requires"] .dep-item[data-state="running"] .dep-item__name').textContent() === 'osu!'
      && await overlayDetails.locator('[data-section="optional"] .dep-item[data-state="running"] .dep-item__name').textContent() === 'API v1 fixture',
      'the overlay drawer lists its required and optional plugins with their state');
    await page.screenshot({ path: `${evidence}/overlay-dependencies-drawer.png` });
    await closeWithEscape(page);
    check(await overlayOpener.evaluate((control) => control === document.activeElement), 'Escape returns focus to the overlay summary');
    await overlayOpener.click();
    await overlayDetails.getByRole('link', { name: 'osu!', exact: true }).click();
    await page.locator('details.plugins-bundled .plugin-row[data-plugin-id="vosu.osu"]').waitFor({ state: 'visible' });
    check(await page.evaluate(() => document.activeElement?.dataset.pluginId) === 'vosu.osu', 'a provider link focuses its bundled plugin row');
    await context.close();
  }
}
