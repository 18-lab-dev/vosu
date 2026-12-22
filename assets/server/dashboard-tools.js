// Tools page: renders the 2.0 `GET /api/tools` ToolView and drives the
// enable, disable, trust and launch actions of the dashboard API in
// docs/tools/protocol.md. A tool may bring its own native backend
// (docs/v2/tool-backends.md); it is part of the same card, and its state shows
// only when it needs the user (dashboard-tool-backend.js).

import { cardBanner, cardIcon, mountPackageImport } from './dashboard-catalog.js';
import { mountCatalogBrowser } from './dashboard-catalog-browse.js';
import { toolAttention } from './dashboard-attention.js';
import { backendCard, backendSection, capabilityText, chooseData, confirmLocalBuild, reviewBackend } from './dashboard-tool-backend.js';
import { openLogs } from './dashboard-runtime.js';
import { arrange, byName, createListToolbar, dependencySections, dependencySummary, el, focusPackage, openDrawer, rowMenu, syncRows, tokensOf } from './dashboard-list.js';

// `running` means servable: valid, enabled, trusted and every `requires`
// entry resolved.
const STATUS_LABELS = {
  running: 'Ready',
  blocked: 'Blocked',
  untrusted: 'Untrusted',
  disabled: 'Disabled',
  invalid: 'Invalid',
};
// system.css .v-dot states for each tool status.
const STATUS_DOTS = {
  running: 'ok',
  invalid: 'error',
  blocked: 'warn',
  untrusted: 'warn',
};
const SOURCE_LABELS = { dev: 'Dev', official: 'Official', 'official-fixture': 'Official fixture', user: 'User' };
function sourceLabel(view) {
  if (view.local_build) return 'Local build';
  return view.fixture && view.source === 'user' ? 'Official fixture (inactive)' : SOURCE_LABELS[view.source] ?? view.source;
}
const BUSY_LABELS = {
  enable: 'Enabling…',
  disable: 'Disabling…',
  trust: 'Trusting…',
};
// `status_detail` of a package with only the 1.x `tool.toml`.
const LEGACY_DETAIL = 'needs-2.0-update';
const LEGACY_MESSAGE = 'Needs a 2.0 update from the catalog';
const AUTHORING_DOCS = 'https://github.com/18-lab-dev/vosu/blob/v2/main/docs/tools/create-a-tool.md';
const POLL_MS = 3000;

function formatDetail(detail) {
  if (!detail) return '';
  return detail === LEGACY_DETAIL ? LEGACY_MESSAGE : String(detail);
}

function list(values) {
  return Array.isArray(values) ? values : [];
}

function statusOf(view) {
  return String(view.status ?? 'invalid');
}

function cardStatus(view) {
  const backend = backendCard(view);
  if (backend) return backend;
  const status = statusOf(view);
  return { label: STATUS_LABELS[status] ?? status, dot: STATUS_DOTS[status] ?? 'idle' };
}

export function mountTools({
  root,
  results,
  requestJson,
  notify,
  setBusy,
  errorText,
  absoluteHttpUrl,
  confirmAction,
  createActionDialog,
  currentTheme,
  announce = () => {},
  rovingGrid = () => null,
  setCount,
  openToolSettings,
}) {
  if (!root) return null;
  // Cards are re-rendered by polling; a live region would re-announce them.
  // Action outcomes are announced through the toast instead.
  results?.removeAttribute('aria-live');

  const state = {
    tools: [],
    // Keyed rows (dashboard-list.js syncRows): key -> { node, signature }.
    rows: new Map(),
    pending: new Set(),
    loaded: false,
    query: '',
    timer: 0,
    // A build with local official builds lets a tool installed from the
    // official catalog source be replaced by a local build ZIP.
    localOfficial: false,
  };
  const banner = el('p', { className: 'tools-loading', text: 'Reading the tool registry…', attrs: { role: 'status' } });
  root.setAttribute('aria-busy', 'true');
  root.replaceChildren(banner);

  async function openToolsRoot(button) {
    setBusy(button, true, 'Opening…');
    try {
      await requestJson('/api/tools/open-root', { method: 'POST' });
      notify('Opened the tools folder.', 'success');
    } catch (error) {
      notify(`Could not open the tools folder: ${errorText(error)}`, 'error', 5000);
    } finally {
      setBusy(button, false);
    }
  }

  async function rescanTools(button) {
    setBusy(button, true, 'Rescanning…');
    try {
      await requestJson('/api/tools/rescan', { method: 'POST' });
      await refresh();
      notify('Tools rescanned.', 'success');
    } catch (error) {
      notify(`Could not rescan tools: ${errorText(error)}`, 'error', 5000);
    } finally {
      setBusy(button, false);
    }
  }

  const openFolderButton = el('button', {
    className: 'button',
    text: 'Open tools folder',
    attrs: { type: 'button', 'data-tools-action': 'open-root' },
  });
  openFolderButton.addEventListener('click', () => openToolsRoot(openFolderButton));
  const rescanButton = el('button', {
    className: 'button',
    text: 'Rescan',
    attrs: { type: 'button', 'data-tools-action': 'rescan' },
  });
  rescanButton.addEventListener('click', () => rescanTools(rescanButton));
  // Folder actions share the page head's one row with the title and search,
  // as on Overlays.
  const actions = el('div', {
    className: 'page-actions', attrs: { role: 'group', 'aria-label': 'Tools folder actions' },
  }, openFolderButton, rescanButton);
  mountPackageImport({
    actions, endpoint: '/api/tools/import', requestJson, notify, errorText, setBusy, confirmAction,
    onImported: refresh,
  });
  // "Replace with local build…": uploads a ZIP of the owner's own build of an
  // official catalog tool. One confirmation approves exactly that build and,
  // when the stored data belongs to the catalog version, hands it over. The
  // catalog record stays, so the catalog version can come back.
  const replaceInput = el('input', { attrs: { type: 'file', accept: '.zip,application/zip', hidden: '' } });
  actions.append(replaceInput);
  let replacing = null;
  replaceInput.addEventListener('change', async () => {
    const file = replaceInput.files[0];
    replaceInput.value = '';
    const target = replacing;
    replacing = null;
    if (!file || !target) return;
    if (!/\.zip$/i.test(file.name)) {
      notify('Choose one .zip file with the tool build.', 'error', 5000);
      return;
    }
    // The list leaves out how much data there is; one tool's view has it.
    const current = await requestJson(api(target.id)).catch(() => null);
    await replaceWith(target, file, current ? current.local_build_data : target.question);
  });
  async function replaceWith(target, file, question) {
    if (!await confirmLocalBuild({ name: target.name, file: file.name, question })) return;
    const query = new URLSearchParams({ filename: file.name, replace: 'true', approve: 'true', ...(question ? { hand_over: 'true' } : {}) });
    notify(`Replacing ${target.name}…`, 'info', 0);
    try {
      const item = await requestJson(`/api/tools/import?${query}`, {
        method: 'POST', body: file, headers: { 'Content-Type': 'application/zip' },
      });
      if (item.errors?.length) notify(`Replaced ${target.name}, but: ${item.errors.join('; ')}`, 'error', 0);
      else notify(`Replaced ${target.name} with ${file.name}.`, 'success');
    } catch (error) {
      // The data came to belong to another version after the card was drawn:
      // the same confirmation again, now with the question.
      if (error.code === 'data_owner' && error.data_owner) {
        notify(`${target.name} was not replaced yet: its stored data needs your decision.`, 'info');
        return replaceWith(target, file, error.data_owner);
      }
      notify(error.code === 'replacement_failed'
        ? `Your build of ${target.name} did not start, so the previous version is back: ${errorText(error)}`
        : `Could not replace ${target.name}: ${errorText(error)}`, 'error', 0);
    } finally {
      await refresh();
    }
  }
  // Only a canonical tool from an official catalog source, or a local build
  // that already took its place.
  const replaceable = (view, isCanonical) => state.localOfficial && isCanonical
    && (view.source === 'official' || view.source === 'official-fixture' || view.local_build === true)
    && Boolean(catalog.record('tool', view.id));
  const head = document.querySelector('.page-head');
  head?.insertBefore(actions, head.querySelector('.search-form'));
  const installedHeader = el('header', { className: 'tools-catalog__header tools-installed__header' },
    el('h2', { text: 'Installed tools', attrs: { id: 'tools-installed-title' } }),
    el('p', { className: 'plugins__intro', text: 'Tools open in a browser tab. Some also run their own native code on this computer.' }));
  // Chips, sort and view; the view also lays out the Available catalog list.
  const toolbar = createListToolbar({
    page: 'tools',
    noun: 'tools',
    filters: [{ key: 'all', label: 'All' }, { key: 'attention', label: 'Needs attention' }, { key: 'ready', label: 'Ready' }, { key: 'disabled', label: 'Disabled' }],
    sorts: [{ key: 'attention', label: 'Needs attention first' }, { key: 'name', label: 'Name' }],
    views: ['list', 'grid'],
    defaultView: 'list',
    onChange: () => { applyView(); render(); },
  });
  root.before(installedHeader, toolbar.element);
  root.setAttribute('aria-labelledby', 'tools-installed-title');
  window.addEventListener('vosu:show-attention', () => toolbar.setFilter('attention'));
  function applyView() {
    document.querySelectorAll('.tools-root').forEach((list) => { list.dataset.view = toolbar.state.view; });
  }

  const api = (id, suffix = '') => `/api/tools/${encodeURIComponent(id)}${suffix}`;
  // Catalog v2: tools to install through a reviewed plan and
  // catalog-installed packages (dashboard-catalog-browse.js).
  const catalog = mountCatalogBrowser({
    anchor: root, kind: 'tool', includeOffers: false, includeInstalled: true,
    requestJson, notify, errorText, setBusy, rovingGrid,
    matches: (entry, query) => catalogMatches(entry, tokensOf(query)),
    // What a card offers depends on its installed record.
    onInstalled: () => render(),
  });
  // A catalog install/uninstall changes the installed cards and the open
  // drawer's Uninstall action.
  window.addEventListener('vosu:catalog-changed', async () => { await refresh(); refreshOpenDetails(); });
  // One Tab stop per card grid; arrows move between cards.
  rovingGrid(root, '.tool-card');
  applyView();

  // Sorted for the chosen order: attention first (then name) or by name.
  function needsAttention(view) {
    return toolAttention(view) !== null || (statusOf(view) === 'blocked' && cardStatus(view).dot !== 'busy');
  }

  function chipOf(view) {
    if (cardStatus(view).label === STATUS_LABELS.disabled) return 'disabled';
    return statusOf(view) === 'running' ? 'ready' : null;
  }

  function matches(view, tokens) {
    if (tokens.length === 0) return true;
    const text = [
      view.name, view.id, view.author, view.description, view.source, view.status, cardStatus(view).label,
    ].map((value) => String(value ?? '').toLocaleLowerCase()).join(' ');
    return tokens.every((token) => text.includes(token));
  }

  // Available catalog entries have no installed status; matching them through
  // `cardStatus()` would evaluate `undefined` to "Invalid".
  function catalogMatches(entry, tokens) {
    if (tokens.length === 0) return true;
    const text = [
      entry.name, entry.id, entry.summary, entry.description, entry.author, entry.source, entry.kind,
    ].map((value) => String(value ?? '').toLocaleLowerCase()).join(' ');
    return tokens.every((token) => text.includes(token));
  }

  function statusValue(view) {
    const value = el('span', {}, el('span', {
      className: 'tool-status',
      text: cardStatus(view).label,
      attrs: { 'data-status': statusOf(view) },
    }));
    const detail = backendCard(view)?.line ?? formatDetail(view.status_detail);
    if (detail) value.append(el('span', { className: 'tool-detail', text: detail }));
    return value;
  }

  function actionButton(label, action, { primary = false, danger = false, describe } = {}) {
    return el('button', {
      className: `button${primary ? ' button-primary' : ''}${danger ? ' button-danger' : ''}`,
      text: label,
      attrs: { type: 'button', 'data-tool-action': action, 'aria-label': describe },
    });
  }

  // Assign a deterministic per-occurrence key so duplicate tool IDs (e.g. a
  // valid installed tool and an invalid duplicate drop-in) render side-by-side
  // without overwriting each other or rebuilding DOM on every poll.
  function keyedTools(tools = state.tools) {
    const seenIds = new Set();
    const usedKeys = new Set();
    return tools.map((view) => {
      const isCanonical = !seenIds.has(view.id);
      seenIds.add(view.id);
      let key = view.id;
      let count = 1;
      while (usedKeys.has(key)) {
        key = `${view.id}#${count}`;
        count += 1;
      }
      usedKeys.add(key);
      return { key, view, isCanonical };
    });
  }

  // A row (List) or card (Grid) carries identity, status, a one-line reason
  // when something is wrong, the one action the tool's state calls for, and
  // a ⋯ menu; the name opens Details (description, facts, maintenance).
  function renderCard(view, key = view.id, isCanonical = true) {
    const name = view.name || view.id;
    const status = statusOf(view);
    const displayStatus = cardStatus(view);
    const titleId = `tool-title-${key}`;
    const card = el('article', {
      className: 'tool-card',
      attrs: {
        'data-tool-id': view.id, 'data-tool-key': key, 'data-status': status, 'aria-labelledby': titleId,
        'data-attention': String(needsAttention(view)),
      },
    });
    // The name truncates on its own, so the version always stays visible.
    const title = el('h2', { attrs: { id: titleId, title: name } }, el('button', {
      className: 'tool-card__title',
      attrs: { type: 'button', 'data-tool-action': 'details', 'aria-label': `Details for ${name}` },
    }, el('span', { className: 'tool-card__name', text: name }),
    view.version ? el('span', { className: 'tool-card__version', text: `v${view.version}` }) : null));
    const line = el('p', { className: 'tool-card__status' },
      el('span', { className: 'v-dot', attrs: { 'data-state': displayStatus.dot } }),
      el('span', { text: displayStatus.label }));
    if (view.source && view.source !== 'official') {
      line.append(el('span', { className: 'badge', text: sourceLabel(view), attrs: { 'data-source': view.source } }));
    }
    // Core's catalog update source (ToolView `update_available`); the
    // update itself goes through the Available card's reviewed plan.
    if (view.update_available === true) {
      line.append(el('span', { className: 'badge badge-warning', text: 'Update available', attrs: { 'data-update': 'available' } }));
    }
    const banner = cardBanner(view.banner_url);
    if (banner) card.append(banner);
    card.append(el('div', { className: 'tool-card__top' }, cardIcon(name, view.icon_url),
      el('div', { className: 'tool-card__head' }, title, line)));

    const legacy = view.status_detail === LEGACY_DETAIL;
    const backend = backendCard(view);
    if (backend) {
      if (backend.line) card.append(el('p', { className: 'tool-card__blocker', text: backend.line, attrs: { title: backend.line } }));
    } else if (status === 'blocked') {
      const reason = formatDetail(view.status_detail) || 'Waiting for a required plugin';
      card.append(el('p', { className: 'tool-card__blocker', text: reason, attrs: { title: reason } }));
    } else if (legacy) {
      card.append(el('p', { className: 'tool-card__blocker', text: LEGACY_MESSAGE, attrs: { title: LEGACY_MESSAGE } }));
    } else if (status === 'invalid') {
      const reason = formatDetail(view.status_detail);
      if (reason) {
        card.append(el('p', { className: 'tool-card__error', text: reason, attrs: { title: reason } }));
      }
    }
    const dependencies = dependencySummary({ name, dependencies: view.dependencies, attrs: { 'data-tool-action': 'dependencies' } });
    if (dependencies) card.append(dependencies);

    const actions = el('div', { className: 'tool-card__actions' });
    // At most one of these holds: a 1.x package can only be updated to 2.0
    // (vosu refuses every action), a backend that needs the user its own fix,
    // an untrusted tool Trust…, a trusted disabled one Enable, a servable one
    // Open, a blocked one its plugins.
    if (backend?.action) {
      const { key: action, label, verb } = backend.action;
      actions.append(actionButton(label, action, { primary: true, describe: `${verb} ${name}` }));
    } else if (!view.backend && !view.trusted && !view.fixture && status !== 'invalid' && !legacy) {
      actions.append(actionButton('Trust…', 'trust', { primary: true, describe: `Trust ${name}` }));
    }
    const enable = !view.enabled && view.trusted && status !== 'invalid' && !legacy;
    if (enable) actions.append(actionButton('Enable', 'enable', { primary: true, describe: `Enable ${name}` }));
    if (view.ui_url && status === 'running') {
      actions.append(actionButton('Open', 'launch', { primary: true, describe: `Open ${name} in a new tab` }));
    }
    if (status === 'blocked' && !legacy && !backend) {
      actions.append(el('a', {
        className: 'button',
        text: 'Review in Plugins',
        attrs: { href: '/plugins', 'data-tool-action': 'review-plugins', 'aria-label': `Review plugins for ${name}` },
      }));
    }
    const menu = rowMenu(`More actions for ${name}`, [
      view.has_settings && status !== 'invalid' && isCanonical
        ? { label: 'Settings', describe: `Settings for ${name}`, attrs: { 'data-tool-action': 'settings' } } : null,
      // The menu does not repeat the card's own action.
      ...backendItems(view, isCanonical).filter((item) => item && item.attrs['data-tool-action'] !== backend?.action?.key),
      status !== 'invalid' && view.trusted && view.enabled
        ? { label: 'Disable', describe: `Disable ${name}`, attrs: { 'data-tool-action': 'disable' } } : null,
      replaceable(view, isCanonical)
        ? { label: 'Replace with local build…', describe: `Replace ${name} with a local build`, attrs: { 'data-tool-action': 'replace-local' } } : null,
      view.local_build && isCanonical && catalog.record('tool', view.id)
        ? { label: 'Use the catalog version…', describe: `Use the catalog version of ${name}`, attrs: { 'data-tool-action': 'catalog-version' } } : null,
      view.backend?.approval.approved && view.backend.approval.required && isCanonical
        ? { label: 'Revoke approval…', describe: `Revoke approval of ${name}`, danger: true, attrs: { 'data-tool-action': 'backend-revoke' } } : null,
      isCanonical && catalog.record('tool', view.id)
        ? { label: 'Uninstall…', describe: `Uninstall ${name}`, danger: true, attrs: { 'data-tool-action': 'catalog-uninstall' } } : null,
    ]);
    if (menu) actions.append(menu);
    card.append(actions);
    return card;
  }

  // Restart and Logs for a tool that brings native code.
  function backendItems(view, isCanonical) {
    if (!view.backend || !isCanonical) return [];
    const name = view.name || view.id;
    return [
      ['running', 'failed', 'backoff'].includes(view.backend.state)
        ? { label: 'Restart', describe: `Restart ${name}`, attrs: { 'data-tool-action': 'backend-restart' } } : null,
      { label: 'Logs', describe: `Logs for ${name}`, attrs: { 'data-tool-action': 'backend-logs' } },
    ];
  }

  function detailsContent(view, isCanonical = true) {
    const name = view.name || view.id;
    const status = statusOf(view);
    const legacy = view.status_detail === LEGACY_DETAIL;
    const homepage = absoluteHttpUrl(view.homepage);
    const facts = el('dl', { className: 'v-facts' });
    const add = (label, value) => { if (value !== null && value !== undefined) facts.append(el('dt', { text: label }), el('dd', {}, value)); };
    add('Status', statusValue(view));
    add('Version', view.version ? `v${view.version}` : null);
    add('Author', view.author || null);
    add('Source', sourceLabel(view) ?? null);
    if (homepage) add('Homepage', el('a', { text: new URL(homepage).host, attrs: { href: homepage, target: '_blank', rel: 'noopener noreferrer' } }));
    // What the tool needs from plugins; an unmet requirement links to Plugins.
    const sections = legacy ? [] : dependencySections({ dependencies: view.dependencies });
    if (list(view.dependencies).some((dependency) => !dependency.optional && !dependency.satisfied)) {
      sections.find((section) => section.dataset.section === 'requires')
        ?.append(el('a', { className: 'button button--sm tool-details__review', text: 'Review in Plugins', attrs: { href: '/plugins' } }));
    }
    const backend = backendSection(view, backendItems(view, isCanonical).filter(Boolean)
      .map(({ label, describe, attrs }) => actionButton(label, attrs['data-tool-action'], { describe })));

    const actions = el('div', { className: 'v-row' });
    if (status !== 'invalid' && view.trusted && view.enabled) {
      actions.append(actionButton('Disable', 'disable', { danger: true, describe: `Disable ${name}` }));
    }
    // Catalog-installed tools are uninstalled here, through a preview.
    if (isCanonical && catalog.record('tool', view.id)) {
      actions.append(actionButton('Uninstall…', 'catalog-uninstall', { danger: true, describe: `Uninstall ${name}` }));
    }
    return [
      view.description ? el('p', { className: 'tool-details__description', text: view.description }) : null,
      facts,
      backend,
      ...sections,
      actions.childElementCount ? actions : null,
    ].filter(Boolean);
  }

  function refreshOpenDetails() {
    const open = state.details;
    const current = open && keyedTools().find((entry) => entry.key === open.key);
    if (current && open.dialog.open) {
      open.signature = state.rows.get(open.key)?.signature;
      open.body.replaceChildren(...detailsContent(current.view, current.isCanonical));
    }
  }

  // One drawer, refreshed by polling while it is open.
  function openDetails(view, key = view.id, isCanonical = true, opener = null) {
    state.details?.dialog.close();
    const control = opener?.dataset.rowControl;
    const { dialog, body } = openDrawer({
      title: view.name || view.id,
      className: 'tool-details',
      attrs: { 'data-tool-id': view.id, 'data-tool-key': key },
      content: detailsContent(view, isCanonical),
      opener,
      restoreFocus: () => state.rows.get(key)?.node
        .querySelector(control ? `[data-row-control="${CSS.escape(control)}"]` : '[data-tool-action="details"]'),
    });
    dialog.addEventListener('click', handleAction);
    dialog.addEventListener('close', () => {
      if (state.details?.dialog === dialog) state.details = null;
    }, { once: true });
    state.details = { dialog, body, id: view.id, key, signature: state.rows.get(key)?.signature };
  }

  function emptyState() {
    const open = el('button', {
      className: 'button',
      text: 'Open tools folder',
      attrs: { type: 'button', 'data-tools-action': 'open-root' },
    });
    open.addEventListener('click', () => openToolsRoot(open));
    return el('div', { className: 'empty-state' },
      el('h2', { text: 'No tools yet' }),
      el('p', {}, 'Install one from Available, drop a tool folder into the tools folder, or run ', el('code', { text: 'vosu --tool <directory>' }), '.'),
      el('div', { className: 'counter-actions' },
        open,
        el('a', {
          className: 'button',
          text: 'Authoring guide',
          attrs: { href: AUTHORING_DOCS, target: '_blank', rel: 'noopener noreferrer' },
        })));
  }

  function errorState(error) {
    const retry = el('button', { className: 'button button-primary', text: 'Try again', attrs: { type: 'button' } });
    retry.addEventListener('click', () => {
      root.replaceChildren(banner);
      banner.textContent = 'Reading the tool registry…';
      refresh();
    });
    return el('div', { className: 'empty-state tool-error', attrs: { role: 'alert' } },
      el('h2', { text: 'Tools are unavailable' }),
      el('p', { text: `vosu did not return its tool list: ${errorText(error)}` }),
      retry);
  }

  // Search and the chip both narrow by hiding rows; nothing is rebuilt.
  function applyFilter() {
    const tokens = tokensOf(state.query);
    const counts = { all: state.tools.length, attention: 0, ready: 0, disabled: 0 };
    let visible = 0;
    for (const { key, view } of keyedTools()) {
      const attention = needsAttention(view);
      const chip = chipOf(view);
      if (attention) counts.attention += 1;
      if (chip) counts[chip] += 1;
      const card = state.rows.get(key)?.node;
      if (!card) continue;
      const { filter } = toolbar.state;
      const show = matches(view, tokens) && (filter === 'all' || (filter === 'attention' ? attention : chip === filter));
      if (card.hidden === show) card.hidden = !show;
      if (show) visible += 1;
    }
    toolbar.setCounts(counts);
    toolbar.setSummary(visible, state.tools.length);
    toolbar.element.hidden = state.tools.length === 0;
    let empty = root.querySelector(':scope > .no-results');
    const showEmpty = state.tools.length > 0 && visible === 0;
    if (showEmpty && !empty) {
      empty = el('div', { className: 'no-results' },
        el('h2', { text: 'No matching tools' }),
        el('p', { text: tokens.length ? 'Try fewer words, an author, or a status such as ready.' : 'Nothing in this view. Choose All to see every tool.' }));
      root.append(empty);
    } else if (!showEmpty) {
      empty?.remove();
    }
    if (tokens.length) announce(`${visible} of ${state.tools.length} tools match`);
  }

  function sorted(entries) {
    const name = (entry) => entry.view.name || entry.view.id;
    const compare = (a, b) => byName(name(a), name(b)) || byName(a.key, b.key);
    if (toolbar.state.sort === 'name') return [...entries].sort(compare);
    return [...entries].sort((a, b) => Number(needsAttention(b.view)) - Number(needsAttention(a.view)) || compare(a, b));
  }

  // Rebuilds only rows whose view changed (focus stays on the same control),
  // then moves rows into the chosen order.
  function render() {
    if (!state.loaded) return;
    if (state.tools.length === 0) {
      for (const { node } of state.rows.values()) node.remove();
      state.rows.clear();
      state.details?.dialog.close();
      toolbar.element.hidden = true;
      if (!root.querySelector(':scope > .empty-state')) root.replaceChildren(emptyState());
      return;
    }
    root.querySelector(':scope > .empty-state')?.remove();
    banner.remove();
    const entries = sorted(keyedTools());
    const nodes = syncRows(state.rows, entries.map(({ key, view, isCanonical }) => ({
      key,
      signature: JSON.stringify([view, isCanonical && Boolean(catalog.record('tool', view.id))]),
      render: () => renderCard(view, key, isCanonical),
    })), { keep: (key) => state.pending.has(entries.find((entry) => entry.key === key)?.view.id) });
    arrange(root, nodes);
    applyFilter();
    const open = state.details;
    const current = open && entries.find((entry) => entry.key === open.key);
    const signature = current && state.rows.get(open.key)?.signature;
    if (current && open.dialog.open && signature !== open.signature) {
      open.signature = signature;
      open.body.replaceChildren(...detailsContent(current.view, current.isCanonical));
    } else if (open && !current) open.dialog.close();
  }

  async function refresh() {
    window.clearTimeout(state.timer);
    try {
      const firstLoad = !state.loaded;
      const payload = await requestJson('/api/tools');
      state.tools = list(payload.tools).filter((view) => view && typeof view.id === 'string');
      state.localOfficial = payload.local_official_builds === true;
      state.loaded = true;
      setCount(state.tools.length);
      render();
      if (firstLoad) focusPackage(root, 'data-tool-id');
      window.dispatchEvent(new CustomEvent('vosu:tools-changed', { detail: state.tools }));
    } catch (error) {
      if (!state.loaded) {
        root.replaceChildren(errorState(error));
        root.setAttribute('aria-busy', 'false');
        return;
      }
      // Keep the last known cards; the next poll retries.
      banner.textContent = `Lost contact with vosu · retrying (${errorText(error)})`;
      if (root.firstElementChild !== banner) root.prepend(banner);
    } finally {
      if (state.loaded) root.setAttribute('aria-busy', 'false');
    }
    if (document.visibilityState === 'visible') state.timer = window.setTimeout(refresh, POLL_MS);
  }

  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'visible' && state.loaded) refresh();
    else window.clearTimeout(state.timer);
  });

  async function launchTarget(view) {
    const { url } = await requestJson(api(view.id, '/launch'), {
      method: 'POST',
      body: JSON.stringify({ theme: currentTheme() }),
    });
    const absolute = absoluteHttpUrl(url);
    if (!absolute) throw new Error('vosu returned an invalid tool address');
    return absolute;
  }

  async function launchFromLink() {
    const page = new URL(window.location.href);
    const id = page.searchParams.get('launch');
    if (id === null) return;
    page.searchParams.delete('launch');
    window.history.replaceState(null, '', page);
    const view = state.tools.find((tool) => tool.id === id);
    if (!view || statusOf(view) !== 'running' || !view.ui_url) {
      notify('This tool is not ready to open. Check its installation and status below.', 'error', 5000);
      return;
    }
    try {
      window.location.assign(await launchTarget(view));
    } catch (error) {
      notify(`Could not open ${view.name || view.id}: ${errorText(error)}`, 'error', 5000);
    }
  }

  async function launch(button, view) {
    // The tab opens inside the click so popup blockers allow it; dropping its
    // opener before it navigates keeps the tool from scripting this dashboard.
    const tab = window.open('', '_blank');
    if (tab) tab.opener = null;
    setBusy(button, true, 'Opening…');
    try {
      const target = await launchTarget(view);
      if (tab) {
        tab.location.replace(target);
      } else if (!window.open(target, '_blank', 'noopener,noreferrer')) {
        notify(`Your browser blocked the new tab for ${view.name || view.id}.`, 'error', 0, {
          label: 'Open here',
          run: () => window.location.assign(target),
        });
      }
    } catch (error) {
      tab?.close();
      notify(`Could not open ${view.name || view.id}: ${errorText(error)}`, 'error', 5000);
    } finally {
      setBusy(button, false);
    }
  }

  async function confirmFor(view, action) {
    if (action !== 'trust') return true;
    const name = view.name || view.id;
    const declared = [...list(view.requires), ...list(view.optional)].map((requirement) => requirement.id);
    const capabilities = declared.length
      ? [
        `vosu will serve ${name}'s pages, and a tab you open from this dashboard can read and run what it declares:`,
        ...declared.map((id) => `• ${capabilityText(id)}`),
      ].join('\n')
      : `vosu will serve ${name}'s pages. It declares nothing beyond its own pages.`;
    return confirmAction(
      `Trust ${name}?`,
      [
        `${name}${view.version ? ` ${view.version}` : ''}${view.author ? ` by ${view.author}` : ''}`,
        '',
        capabilities,
        '',
        'Trust tools only from authors you trust.',
      ].join('\n'),
      'Trust tool',
    );
  }

  async function changeState(button, view, action) {
    if (state.pending.has(view.id)) return;
    if (!await confirmFor(view, action)) return;
    state.pending.add(view.id);
    setBusy(button, true, BUSY_LABELS[action] ?? 'Working…');
    const name = view.name || view.id;
    try {
      // Trust covers what the dialog showed, not a page that changed since.
      const body = action === 'trust' ? { body: JSON.stringify({ manifest_sha256: view.manifest_sha256 }) } : {};
      await requestJson(api(view.id, `/${action}`), { method: 'POST', ...body });
      const done = { enable: 'enabled', disable: 'disabled', trust: 'trusted' };
      notify(`${name} ${done[action] ?? 'updated'}.`, 'success');
    } catch (error) {
      notify(`Could not ${action} ${name}: ${errorText(error)}`, 'error', 5000);
    } finally {
      state.pending.delete(view.id);
      setBusy(button, false);
      await refresh();
    }
  }

  // One backend request. Its answer is the tool's new view, but the list is
  // read again anyway, so that every part of the page agrees.
  // `done` is what to say when nothing else is left to do; `final` says it
  // whatever the new state is.
  async function changeBackend(button, view, { path, method = 'POST', body, busy, done, final = false }) {
    if (state.pending.has(view.id)) return null;
    state.pending.add(view.id);
    setBusy(button, true, busy);
    const name = view.name || view.id;
    try {
      const changed = await requestJson(api(view.id, `/backend/${path}`), { method, ...(body ? { body: JSON.stringify(body) } : {}) });
      const card = final ? null : backendCard(changed);
      if (card) notify(`${name}: ${card.label}. ${card.line}`.trim(), card.dot === 'error' ? 'error' : 'info', 5000);
      else notify(`${name} ${done}.`, 'success');
      return null;
    } catch (error) {
      return error;
    } finally {
      state.pending.delete(view.id);
      setBusy(button, false);
      await refresh();
      keepFocus(view.id);
    }
  }

  // The button that was pressed is gone once the state it fixed is: continue
  // at the same tool instead of at the top of the page.
  function keepFocus(id) {
    if (document.activeElement && document.activeElement !== document.body) return;
    const scope = state.details?.id === id ? state.details.body : state.rows.get(id)?.node.querySelector('.tool-card__actions');
    scope?.querySelector('button, a')?.focus({ preventScroll: true });
  }

  const viewOf = (id) => state.tools.find((view) => view.id === id);

  // Asks, sends the answer, and asks again about the current state when vosu
  // says the answer was about something that has changed since.
  async function ask(button, view, { dialog, stale, notice, request, still }) {
    let current = view;
    let told;
    while (current && still(current)) {
      const body = await dialog(current, { notice: told });
      if (!body) return;
      const error = await changeBackend(button, current, { ...request, body });
      if (!error) return;
      if (error.code !== stale) {
        notify(`${current.name || current.id}: ${errorText(error)}`, 'error', 5000);
        return;
      }
      told = notice;
      current = viewOf(view.id);
    }
  }

  const approveBackend = (button, view) => ask(button, view, {
    dialog: reviewBackend, stale: 'approval_stale', notice: 'The files changed while you were looking. Check this again.',
    still: (current) => current.backend?.state === 'approval_required',
    request: { path: 'approval', busy: 'Starting…', done: 'is ready' },
  });

  const decideData = (button, view) => ask(button, view, {
    dialog: chooseData, stale: 'data_owner_changed', notice: 'The stored data changed while you were deciding. Check this again.',
    still: (current) => Boolean(current.backend?.data_owner),
    request: { path: 'data', busy: 'Saving…', done: 'is ready' },
  });

  async function restartBackend(button, view) {
    const error = await changeBackend(button, view, {
      path: 'restart', body: { generation: view.backend.generation }, busy: 'Restarting…', done: 'restarted',
    });
    if (error) notify(`Could not restart ${view.name || view.id}: ${errorText(error)}`, 'error', 5000);
  }

  async function revokeBackend(button, view) {
    const name = view.name || view.id;
    if (!await confirmAction(`Revoke approval of ${name}?`,
      `${name} stops now and stays blocked until you approve it again. Its data and settings stay.`, 'Revoke', { danger: true })) return;
    const error = await changeBackend(button, view, { path: 'approval', method: 'DELETE', busy: 'Revoking…', done: 'stopped and is no longer approved', final: true });
    if (error) notify(`Could not revoke approval of ${name}: ${errorText(error)}`, 'error', 5000);
  }

  // The catalog's version again, through the ordinary reviewed plan.
  function reinstall(view, title) {
    const record = catalog.record('tool', view.id);
    const name = view.name || view.id;
    if (!record) {
      notify(`${name} is no longer listed as installed from a catalog. Install it again from Available.`, 'error', 5000);
      return;
    }
    catalog.reinstall(record, name, title).catch((error) => notify(`${name}: ${errorText(error)}`, 'error'));
  }

  const backendActions = {
    'backend-review': approveBackend, 'backend-data': decideData, 'backend-restart': restartBackend, 'backend-revoke': revokeBackend,
  };

  function handleAction(event) {
    const button = event.target.closest('[data-tool-action]');
    if (!button || button.disabled) return;
    const container = button.closest('[data-tool-key], [data-tool-id]');
    const key = container?.dataset.toolKey;
    const id = container?.dataset.toolId;
    const entry = key
      ? keyedTools().find((candidate) => candidate.key === key)
      : keyedTools().find((candidate) => candidate.view.id === id);
    if (!entry) return;
    const { view, isCanonical } = entry;
    const action = button.dataset.toolAction;
    if (action === 'launch') launch(button, view);
    else if (action === 'details' || action === 'dependencies') openDetails(view, entry.key, isCanonical, button);
    else if (action === 'settings' && isCanonical && statusOf(view) !== 'invalid') {
      openToolSettings(view.id, view.name || view.id);
    } else if (action === 'replace-local' && replaceable(view, isCanonical)) {
      replacing = { id: view.id, name: view.name || view.id, question: view.local_build_data };
      replaceInput.click();
    } else if (action === 'catalog-uninstall' && isCanonical) {
      const record = catalog.record('tool', view.id);
      if (record) catalog.uninstall(record, view.name || view.id);
    } else if (action === 'reinstall') {
      reinstall(view, `Reinstall ${view.name || view.id}?`);
    } else if (action === 'catalog-version') {
      reinstall(view, `Use the catalog version of ${view.name || view.id}?`);
    } else if (action === 'backend-logs') {
      openLogs({ url: api(view.id, '/backend/logs'), name: view.name || view.id, requestJson, notify, setBusy, errorText });
    } else if (action in backendActions) {
      backendActions[action](button, view);
    } else if (action in BUSY_LABELS) changeState(button, view, action);
  }
  root.addEventListener('click', handleAction);

  refresh().then(launchFromLink);

  return (query) => {
    state.query = query;
    applyFilter();
    catalog.filter(query);
  };
}
