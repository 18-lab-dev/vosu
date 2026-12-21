// Catalog v2 listings: tools on the Tools page, plugins and game-support
// offers on the Plugins page, overlays on the Available page, and installed
// catalog web packages with uninstall and keep (promote). Every install goes
// through a reviewed plan (dashboard-catalog-flow.js); nothing here installs
// directly.
import { button, cardBanner, cardIcon, catalogArt, image, newerHostNote, node, sourceFailures } from './dashboard-catalog.js';
import { deleteLeftoverData, installFlow, planRequest, promote, reviewPlan, storedPaths, storedSettings, uninstallFlow } from './dashboard-catalog-flow.js';

const KIND_LABELS = { tool: 'Tool', plugin: 'Plugin', overlay: 'Overlay' };

function installableNotice(entry) {
  if (!entry.host_supported) return node('span', 'Needs a different vosu version', 'field-help');
  if (!entry.target_supported) return node('span', 'Not available for this platform', 'field-help');
  if (entry.too_large) {
    const note = node('span', 'Too large to install; raise the package limit in ', 'field-help');
    const link = node('a', 'Settings');
    link.href = '/settings';
    note.append(link);
    return note;
  }
  return null;
}

function sourceBadge(entry) {
  const label = entry.fixture ? 'Official fixture' : entry.official ? 'Official' : entry.source_trusted ? 'Trusted catalog' : 'User catalog';
  const badge = node('span', label, 'badge');
  badge.dataset.source = entry.official ? 'official' : 'user';
  badge.title = entry.source;
  return badge;
}

// The action an entry offers: Install, Update (another version from the
// same source), or nothing when it is installed as listed.
function offer(entry) {
  const installed = entry.installed;
  if (!installed) return 'install';
  if (installed.source !== entry.source) return null;
  return installed.version === entry.version ? null : 'update';
}

function startInstall(entry, control, context) {
  control.disabled = true;
  installFlow({ entry, ...context })
    .catch((error) => context.notify(`${entry.name || entry.id}: ${context.errorText(error)}`, 'error'))
    .finally(() => { if (control.isConnected) control.disabled = false; });
}

function entryCard(entry, context) {
  const titleId = `catalog-${entry.kind}-${entry.id}-${entry.source}`.replace(/[^A-Za-z0-9_-]/g, '-');
  const card = node('article', undefined, 'tool-card catalog-entry');
  card.dataset.catalogEntry = entry.id;
  card.dataset.catalogKind = entry.kind;
  card.dataset.catalogSource = entry.source;
  if (entry.kind === 'tool') card.dataset.catalogTool = entry.id;
  card.setAttribute('aria-labelledby', titleId);
  const banner = cardBanner(catalogArt(entry.banner_url));
  if (banner) card.append(banner);
  const top = node('div', undefined, 'tool-card__top');
  const head = node('div', undefined, 'tool-card__head');
  const title = node('h2'); title.id = titleId; title.title = `${entry.name} · ${entry.author ?? ''} · ${entry.source}`;
  title.append(node('span', entry.name, 'tool-card__name'), node('span', `v${entry.version}`, 'tool-card__version'));
  const chips = node('p', undefined, 'tool-card__status');
  chips.append(node('span', KIND_LABELS[entry.kind] ?? entry.kind, 'badge'), sourceBadge(entry));
  if (entry.kind === 'plugin') {
    chips.append(node('span', 'Native code', 'badge badge-warning'),
      node('span', entry.runtime === 'in-process' ? 'In-process' : 'Process', 'badge'));
  }
  if (entry.installed) chips.append(node('span', entry.installed.version === entry.version ? 'Installed' : `Installed v${entry.installed.version}`, 'badge'));
  head.append(title, chips);
  top.append(cardIcon(entry.name || entry.id, catalogArt(entry.icon_url)), head);
  card.append(top);
  if (entry.description) card.append(node('p', entry.description, 'tool-card__description'));
  const actions = node('div', undefined, 'tool-card__actions');
  const action = offer(entry);
  const blocked = installableNotice(entry);
  if (action) {
    const label = action === 'update' ? 'Update' : 'Install';
    const control = button(`${label}…`, () => startInstall(entry, control, context), {
      className: action === 'update' ? 'button button-update' : 'button button-primary',
      disabled: Boolean(blocked),
      describe: `${label} ${entry.name} from ${entry.source}`,
    });
    actions.append(control);
  }
  if (blocked) actions.append(blocked);
  card.append(actions);
  return card;
}

async function fetchEntries(requestJson, refresh) {
  if (refresh) await requestJson('/api/catalog/refresh', { method: 'POST' });
  const [entries, sources] = await Promise.all([
    requestJson('/api/catalog/entries'),
    requestJson('/api/catalog/sources'),
  ]);
  if (!entries.fetched && !refresh) return fetchEntries(requestJson, true);
  return { entries: entries.entries ?? [], sources: sources.sources ?? [] };
}

// Tools or Plugins page: catalog entries of `kind` (`'tool'`, `'plugin'`, or
// `null` for both), optional game offers and optional installed web packages.
export function mountCatalogBrowser({
  anchor,
  kind = null,
  includeOffers = true,
  includeInstalled = true,
  requestJson,
  notify,
  errorText,
  setBusy,
  rovingGrid = () => null,
  matches = () => true,
}) {
  const context = { requestJson, notify, errorText };
  const offers = node('section', undefined, 'catalog-offers');
  offers.setAttribute('aria-labelledby', 'catalog-offers-title');
  offers.hidden = true;
  const offersTitle = node('h2', 'Game support available'); offersTitle.id = 'catalog-offers-title';
  const offerList = node('ul', undefined, 'catalog-offers__list');
  offers.append(offersTitle, offerList);

  const refresh = button('Refresh catalog', () => load(true));
  const header = node('header', undefined, 'tools-catalog__header');
  const heading = node('h2', 'Available'); heading.id = 'tools-available-title';
  header.append(heading, refresh);
  const status = node('div', 'Fetching catalog sources…', 'tools-loading');
  const cards = node('div', undefined, 'tools-root');
  cards.setAttribute('aria-labelledby', 'tools-available-title');
  const available = node('section', undefined, 'tools-catalog');
  available.setAttribute('aria-labelledby', 'tools-available-title');
  available.append(header, status, cards);

  // Installed plugins are managed on the Plugins page (dashboard-plugins.js).
  // Each installed web tool's own ⋯ menu offers Uninstall…, so this record
  // list (which also covers catalog overlays, and Keep) starts folded.
  const installedTitle = node('h2', 'Web tools and overlays from catalogs'); installedTitle.id = 'catalog-installed-title';
  const installedCount = node('span', '', 'catalog-installed__count');
  const installedSummary = node('summary');
  installedSummary.append(installedTitle, installedCount);
  const installedList = node('ul', undefined, 'catalog-installed__list');
  const installed = node('details', undefined, 'catalog-installed');
  installed.setAttribute('aria-labelledby', 'catalog-installed-title');
  installed.append(installedSummary, installedList);
  const sections = [];
  if (includeOffers) sections.push(offers);
  sections.push(available);
  if (includeInstalled) sections.push(installed);

  // What removed plugins left behind, on the Plugins page.
  const leftoverTitle = node('h2', 'Data and settings of removed plugins'); leftoverTitle.id = 'catalog-leftover-title';
  const leftoverCount = node('span', '', 'catalog-installed__count');
  const leftoverSummary = node('summary');
  leftoverSummary.append(leftoverTitle, leftoverCount);
  const leftoverList = node('ul', undefined, 'catalog-installed__list');
  const leftover = node('details', undefined, 'catalog-installed');
  leftover.id = 'catalog-leftover';
  leftover.hidden = true;
  leftover.setAttribute('aria-labelledby', 'catalog-leftover-title');
  leftover.append(leftoverSummary, leftoverList);
  if (kind === 'plugin') sections.push(leftover);
  anchor.after(...sections);
  const grid = rovingGrid(cards, '.tool-card');

  const noun = kind === 'tool' ? 'tools' : kind === 'plugin' ? 'plugins' : 'tools or plugins';
  const installedLabel = kind === 'plugin' ? 'Installed plugins' : 'Installed tools';
  let entries = [];
  let records = [];
  let query = '';
  // Updates first, then what can be installed, then what already is.
  const rank = (entry) => ({ update: 0, install: 1 }[offer(entry)] ?? 2);
  function render() {
    const scoped = entries.filter((entry) => (kind ? entry.kind === kind : entry.kind !== 'overlay'));
    const shown = scoped.filter((entry) => matches(entry, query)).sort((a, b) => rank(a) - rank(b));
    cards.replaceChildren(...shown.map((entry) => entryCard(entry, context)));
    if (!shown.length) cards.append(node('p', scoped.length ? `No matching catalog ${noun}.` : `No catalog ${noun} are available from the enabled sources.`, 'tools-loading'));
    grid?.refresh();
  }
  function renderInstalled() {
    const web = records.filter((record) => record.kind !== 'plugin');
    installed.hidden = !web.length;
    installedCount.textContent = String(web.length);
    installedList.replaceChildren(...web.map((record) => {
      const item = node('li', undefined, 'catalog-installed__item');
      item.dataset.installed = record.id;
      const matched = entries.find((entry) => entry.kind === record.kind && entry.id === record.id);
      const displayName = record.name || matched?.name || record.id;
      const label = node('p');
      if (displayName !== record.id) {
        label.append(node('strong', displayName), ' ', node('code', record.id));
      } else {
        label.append(node('strong', record.id));
      }
      label.append(` ${KIND_LABELS[record.kind] ?? record.kind} v${record.version} `,
        node('span', record.installed_for === 'dependency' ? 'Dependency' : 'Requested', 'badge'));
      const source = node('p', undefined, 'field-help'); source.append('From ', node('code', record.source));
      if (record.fixture) source.append(' (official fixture)');
      const actions = node('div', undefined, 'tool-card__actions');
      if (record.installed_for === 'dependency') {
        actions.append(button('Keep', () => promote({ target: record, name: displayName, ...context }), {
          describe: `Keep ${displayName} even when nothing needs it`,
        }));
      }
      actions.append(button('Uninstall…', () => uninstallFlow({ target: record, name: displayName, ...context }), {
        className: 'button button-danger', describe: `Uninstall ${displayName}`,
      }));
      item.append(label, source, actions);
      return item;
    }));
  }
  async function loadOffers() {
    let payload;
    try { payload = await requestJson('/api/catalog/offers'); } catch (_error) { return; }
    const list = payload.offers ?? [];
    offers.hidden = !list.length;
    offerList.replaceChildren(...list.map((entry) => {
      const item = node('li', undefined, 'catalog-offers__item');
      item.dataset.offer = entry.id;
      const text = node('p');
      text.append(node('strong', `Add support for ${entry.name}`), ` — ${entry.process} is running.`);
      if (entry.installed_match) text.append(' An installed plugin already handles it; this is an alternative.');
      const source = node('p', undefined, 'field-help'); source.append(`v${entry.version} from `, node('code', entry.source));
      if (entry.fixture) source.append(' (official fixture)');
      const control = button('Review…', async () => {
        control.disabled = true;
        try {
          const plan = await requestJson(`/api/catalog/offers/${encodeURIComponent(entry.offer_id)}/accept`, { method: 'POST' });
          const replan = planRequest(requestJson, { kind: 'plugin', id: entry.id, source: entry.source });
          await reviewPlan({ plan, title: `Add support for ${entry.name}?`, replan, ...context });
        } catch (error) { notify(errorText(error), 'error'); }
        finally { control.disabled = false; }
      }, { className: 'button button-primary', describe: `Review adding support for ${entry.name}` });
      item.append(text, source, control);
      return item;
    }));
  }
  async function loadLeftovers() {
    let list = [];
    try { list = (await requestJson('/api/catalog/leftover-data')).data ?? []; } catch (_error) { /* a disabled catalog is named elsewhere */ }
    leftover.hidden = !list.length;
    leftoverCount.textContent = String(list.length);
    leftoverList.replaceChildren(...list.map((data) => {
      const item = node('li', undefined, 'catalog-installed__item');
      item.dataset.leftover = data.id;
      const label = node('p');
      label.append(node('strong', data.id));
      const controls = node('div', undefined, 'tool-card__actions');
      controls.append(button('Delete…', () => deleteLeftoverData({ data, ...context }), {
        className: 'button button-danger', describe: `Delete what ${data.id} left behind`,
      }));
      const stored = node('div');
      stored.append(storedPaths(data));
      if (data.settings) stored.append(storedSettings(data.settings));
      item.append(label, stored, controls);
      return item;
    }));
  }
  async function loadInstalled() {
    try { records = (await requestJson('/api/catalog/installed')).packages ?? []; } catch (_error) { records = []; }
    renderInstalled();
  }
  async function load(force = false) {
    setBusy(refresh, true, 'Fetching…');
    try {
      const payload = await fetchEntries(requestJson, force);
      entries = payload.entries;
      status.replaceChildren(...[sourceFailures(payload.sources, () => load(true)), newerHostNote(payload.sources, kind)].filter(Boolean));
      render();
    } catch (error) {
      const failure = node('p', `Couldn't load the catalog: ${errorText(error)}. ${installedLabel} still work. `, 'catalog-failures');
      failure.append(button('Retry', () => load(true), { className: 'link-button' }));
      status.replaceChildren(failure);
    } finally { setBusy(refresh, false); }
    await Promise.all([
      includeInstalled ? loadInstalled() : Promise.resolve(),
      includeOffers ? loadOffers() : Promise.resolve(),
      kind === 'plugin' ? loadLeftovers() : Promise.resolve(),
    ]);
  }
  window.addEventListener('vosu:catalog-changed', () => load(false));
  load(false);
  return {
    filter(next) { query = next; render(); },
    record: (kind, id) => records.find((record) => record.kind === kind && record.id === id) ?? null,
    uninstall: (record, name) => uninstallFlow({ target: record, name, ...context }),
  };
}

// Available page: catalog overlays as the same cards as the community
// catalog's, official sources first, placed above the community disclosure.
// Returns place(tokens) to re-insert the matching cards after a search.
export function mountCatalogOverlays({ root, requestJson, notify, errorText, setCount, initialTokens = [], onPlaced = () => {} }) {
  if (!root) return () => {};
  const context = { requestJson, notify, errorText };
  const status = node('div', undefined, 'catalog-sources-status');
  const syncStatus = (...children) => {
    const items = children.filter(Boolean);
    status.replaceChildren(...items);
    if (items.length) {
      if (!status.isConnected) root.before(status);
    } else status.remove();
  };
  let cards = [];
  let tokens = initialTokens;

  function card(overlay) {
    const article = node('article', undefined, 'counter-card catalog-card catalog-card--source');
    article.dataset.sourceOverlay = overlay.id;
    article.dataset.counterName = overlay.name;
    article.dataset.counterAuthor = overlay.author ?? '';
    // The Available toolbar's chips read these (dashboard-overlays.js).
    article.dataset.catalogState = !overlay.installed ? 'install' : offer(overlay) === 'update' ? 'update' : 'installed';
    article.dataset.official = String(Boolean(overlay.official));
    article.setAttribute('aria-label', overlay.name);
    const gallery = node('div', undefined, 'gallery');
    const art = catalogArt(overlay.preview) ?? catalogArt(overlay.banner_url);
    if (art) {
      const slide = image(art, () => { gallery.className = 'gallery gallery--empty'; gallery.replaceChildren(node('span', 'No preview provided')); });
      slide.className = 'gallery__slide';
      slide.alt = `${overlay.name} preview`;
      gallery.append(slide);
    } else {
      gallery.classList.add('gallery--empty');
      gallery.append(node('span', 'No preview provided'));
    }
    const main = node('div', undefined, 'catalog-card__main');
    const titleRow = node('div', undefined, 'counter-card__title-row');
    const title = node('h2', overlay.name); title.title = overlay.name;
    titleRow.append(title, node('span', `v${overlay.version}`, 'counter-card__version'));
    main.append(titleRow);
    if (overlay.author) {
      const meta = node('p', undefined, 'counter-card__meta');
      meta.append(node('span', `by ${overlay.author}`));
      main.append(meta);
    }
    if (overlay.description) main.append(node('p', overlay.description, 'catalog-card__description'));
    if (Array.isArray(overlay.resolution)) {
      const facts = node('p', undefined, 'catalog-card__facts');
      const size = node('span');
      size.append(node('span', 'Size', 'fact-label'), ` ${overlay.resolution[0]} × ${overlay.resolution[1]}`);
      facts.append(size);
      main.append(facts);
    }
    const footer = node('div', undefined, 'catalog-card__footer');
    const tags = node('p', undefined, 'catalog-card__tags');
    tags.append(sourceBadge(overlay));
    const action = offer(overlay);
    if (overlay.installed && action === 'update') tags.append(node('span', 'Update available', 'badge badge-warning'));
    else if (overlay.installed) tags.append(node('span', 'Installed', 'badge'));
    const actions = node('div', undefined, 'counter-actions');
    const blocked = installableNotice(overlay);
    if (action) {
      const label = action === 'update' ? 'Update' : 'Install';
      const control = button(`${label}…`, () => startInstall(overlay, control, context), {
        className: action === 'update' ? 'button button-update' : 'button button-primary',
        disabled: Boolean(blocked), describe: `${label} ${overlay.name}`,
      });
      actions.append(control);
    } else {
      const link = node('a', 'Open in Overlays', 'button'); link.href = '/';
      actions.append(link);
    }
    if (blocked) actions.append(blocked);
    footer.append(tags, actions);
    main.append(footer);
    article.append(gallery, main);
    return article;
  }
  function matches(element) {
    const text = `${element.dataset.counterName} ${element.dataset.counterAuthor}`.toLowerCase().replace(/[^\p{Alphabetic}\p{N}\s]/gu, '');
    return tokens.every((token) => text.includes(token));
  }
  function place(nextTokens = tokens) {
    tokens = nextTokens;
    root.querySelectorAll(':scope > .catalog-card--source').forEach((element) => element.remove());
    const shown = cards.filter(matches);
    root.prepend(...shown);
    if (shown.length) root.querySelectorAll(':scope > .empty-state:not([role="alert"]):not(.results-loading)').forEach((element) => element.remove());
    onPlaced();
  }
  async function load(force = false) {
    try {
      const payload = await fetchEntries(requestJson, force);
      const overlays = payload.entries.filter((entry) => entry.kind === 'overlay');
      overlays.sort((a, b) => Number(b.official) - Number(a.official));
      cards = overlays.map(card);
      syncStatus(sourceFailures(payload.sources, () => load(true)), newerHostNote(payload.sources, 'overlay'));
      setCount?.(overlays.filter((overlay) => !overlay.installed).length);
      place();
    } catch (error) {
      const failure = node('p', `Couldn't load catalog sources: ${errorText(error)} `, 'catalog-failures');
      failure.setAttribute('role', 'status');
      failure.append(button('Retry', () => load(true), { className: 'link-button' }));
      syncStatus(failure);
    }
  }
  window.addEventListener('vosu:catalog-changed', () => load(false));
  load(false);
  return place;
}
