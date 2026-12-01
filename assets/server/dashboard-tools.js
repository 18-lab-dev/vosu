// Tools page: renders the 2.0 `GET /api/tools` ToolView and drives the
// enable, disable, trust and launch actions of the dashboard API in
// docs/tools/protocol.md. Tools are web-only: there is nothing to start, stop
// or read logs from.

import { cardBanner, cardIcon, mountPackageImport } from './dashboard-catalog.js';
import { mountCatalogBrowser } from './dashboard-catalog-browse.js';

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

function formatCapability(id) {
  const value = String(id ?? '');
  if (value.startsWith('field:')) return `Read data · ${value.slice(6)}`;
  if (value.startsWith('action:')) return `Run action · ${value.slice(7)}`;
  if (value.startsWith('game:')) return `Game support · ${value.slice(5)}`;
  if (value.startsWith('resource:')) return `Read resource · ${value.slice(9)}`;
  return value;
}

function el(tag, { className, text, attrs } = {}, ...children) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined && text !== null) node.textContent = String(text);
  for (const [name, value] of Object.entries(attrs ?? {})) {
    if (value === false || value === null || value === undefined) continue;
    node.setAttribute(name, value === true ? '' : String(value));
  }
  node.append(...children.filter((child) => child !== null && child !== undefined && child !== false));
  return node;
}

function list(values) {
  return Array.isArray(values) ? values : [];
}

function statusOf(view) {
  return String(view.status ?? 'invalid');
}

function cardStatus(view) {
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
  showModal = (dialog) => dialog.showModal(),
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
    cards: new Map(),
    signatures: new Map(),
    pending: new Set(),
    loaded: false,
    query: '',
    timer: 0,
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
  const actions = el('div', {
    className: 'section-header__actions', attrs: { role: 'group', 'aria-label': 'Tools folder actions' },
  }, openFolderButton, rescanButton);
  mountPackageImport({
    actions, endpoint: '/api/tools/import', requestJson, notify, errorText, setBusy, confirmAction,
    onImported: refresh,
  });
  // Web tools are pages vosu serves to the browser, never native code.
  const installedHeader = el('header', { className: 'tools-catalog__header tools-installed__header' },
    el('h2', { text: 'Web tools', attrs: { id: 'tools-installed-title' } }),
    actions,
    el('p', { className: 'plugins__intro', text: 'Pages vosu serves to your browser. They run in the browser tab you open, not inside vosu.' }));
  root.before(installedHeader);
  root.setAttribute('aria-labelledby', 'tools-installed-title');

  const api = (id, suffix = '') => `/api/tools/${encodeURIComponent(id)}${suffix}`;
  // Catalog v2: web tools to install through a reviewed plan and
  // catalog-installed web packages (dashboard-catalog-browse.js).
  const catalog = mountCatalogBrowser({
    anchor: root, kind: 'tool', includeOffers: false, includeInstalled: true,
    requestJson, notify, errorText, setBusy, rovingGrid,
    matches: (entry, query) => catalogMatches(entry, tokensOf(query)),
  });
  // A catalog install/uninstall changes the installed cards and the open
  // drawer's Uninstall action.
  window.addEventListener('vosu:catalog-changed', async () => { await refresh(); refreshOpenDetails(); });
  // One Tab stop per card grid; arrows move between cards.
  rovingGrid(root, '.tool-card');

  function tokensOf(query) {
    return String(query).toLocaleLowerCase().split(/\s+/).filter(Boolean);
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

  function idList(items, render, empty) {
    if (items.length === 0) return document.createTextNode(empty);
    return el('ul', {}, ...items.map(render));
  }

  function statusValue(view) {
    const status = statusOf(view);
    const value = el('span', {}, el('span', {
      className: 'tool-status',
      text: STATUS_LABELS[status] ?? status,
      attrs: { 'data-status': status },
    }));
    const detail = formatDetail(view.status_detail);
    if (detail) value.append(el('span', { className: 'tool-detail', text: detail }));
    return value;
  }

  function dependency(requirement) {
    return el('li', {
      className: 'tool-dependency',
      attrs: { 'data-satisfied': String(Boolean(requirement.satisfied)) },
    }, el('code', { text: requirement.id }), requirement.version ? ` ${requirement.version}` : '',
    el('span', { className: 'tool-dependency__state', text: requirement.satisfied ? 'OK' : 'Unmet' }));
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

  // Cards carry identity, status and the primary actions; everything else
  // (description, facts, maintenance actions) lives in Details.
  function renderCard(view, key = view.id, isCanonical = true) {
    const name = view.name || view.id;
    const status = statusOf(view);
    const displayStatus = cardStatus(view);
    const titleId = `tool-title-${key}`;
    const card = el('article', {
      className: 'tool-card',
      attrs: { 'data-tool-id': view.id, 'data-tool-key': key, 'data-status': status, 'aria-labelledby': titleId },
    });
    // The name truncates on its own, so the version always stays visible.
    const title = el('h2', { attrs: { id: titleId, title: name } }, el('span', { className: 'tool-card__name', text: name }),
      view.version ? el('span', { className: 'tool-card__version', text: `v${view.version}` }) : null);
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
    if (status === 'blocked') {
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

    const actions = el('div', { className: 'tool-card__actions' });
    // A 1.x package can only be updated to 2.0; vosu refuses every action.
    if (!view.trusted && !view.fixture && status !== 'invalid' && !legacy) {
      actions.append(actionButton('Trust…', 'trust', { primary: true, describe: `Trust ${name}` }));
    }
    // A disabled tool's next step is Enable. Open appears once the tool is
    // servable; a blocked tool's card and Details link directly to Plugins.
    const enable = !view.enabled && view.trusted && status !== 'invalid' && !legacy;
    if (enable) actions.append(actionButton('Enable', 'enable', { primary: true, describe: `Enable ${name}` }));
    if (view.ui_url && status === 'running') {
      actions.append(actionButton('Open', 'launch', { primary: true, describe: `Open ${name} in a new tab` }));
    }
    if (status === 'blocked' && !legacy) {
      actions.append(el('a', {
        className: 'button',
        text: 'Review in Plugins',
        attrs: { href: '/plugins', 'data-tool-action': 'review-plugins', 'aria-label': `Review plugins for ${name}` },
      }));
    }
    if (view.has_settings && status !== 'invalid' && isCanonical) {
      actions.append(actionButton('Settings', 'settings', { describe: `Settings for ${name}` }));
    }
    actions.append(actionButton('Details', 'details', { describe: `Details for ${name}` }));
    card.append(actions);
    return card;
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
    const requires = list(view.requires);
    const hasUnmet = requires.some((requirement) => !requirement.satisfied);
    if (hasUnmet && !legacy) {
      add('Requires', el('div', { className: 'tool-dependencies__block' },
        idList(requires, dependency, 'Nothing'),
        el('a', { className: 'button button--sm', text: 'Review in Plugins', attrs: { href: '/plugins' } })));
    } else {
      add('Requires', idList(requires, dependency, 'Nothing'));
    }
    if (list(view.optional).length) add('Uses if present', idList(list(view.optional), dependency, 'Nothing'));
    if (homepage) add('Homepage', el('a', { text: new URL(homepage).host, attrs: { href: homepage, target: '_blank', rel: 'noopener noreferrer' } }));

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
      actions.childElementCount ? actions : null,
    ].filter(Boolean);
  }

  function refreshOpenDetails() {
    const open = state.details;
    const current = open && keyedTools().find((entry) => entry.key === open.key);
    if (current && open.dialog.open) {
      open.signature = state.signatures.get(open.key);
      open.body.replaceChildren(...detailsContent(current.view, current.isCanonical));
    }
  }

  // One drawer, refreshed by polling while it is open.
  function openDetails(view, key = view.id, isCanonical = true) {
    state.details?.dialog.close();
    const titleId = `tool-details-${key}`;
    const dialog = el('dialog', {
      className: 'v-drawer tool-details',
      attrs: { 'aria-labelledby': titleId, 'data-tool-id': view.id, 'data-tool-key': key },
    });
    const close = el('button', { className: 'v-btn v-btn--ghost v-btn--icon', text: '✕', attrs: { type: 'button', 'aria-label': 'Close details' } });
    const body = el('div', { className: 'v-drawer__body' }, ...detailsContent(view, isCanonical));
    dialog.append(el('header', { className: 'v-drawer__head' }, el('h3', { text: view.name || view.id, attrs: { id: titleId } }), close), body);
    close.addEventListener('click', () => dialog.close());
    dialog.addEventListener('click', handleAction);
    dialog.addEventListener('close', () => {
      dialog.remove();
      if (state.details?.dialog === dialog) state.details = null;
    }, { once: true });
    document.body.append(dialog);
    state.details = { dialog, body, id: view.id, key, signature: state.signatures.get(key) };
    showModal(dialog);
    close.focus();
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

  function applyFilter() {
    const tokens = tokensOf(state.query);
    let visible = 0;
    for (const { key, view } of keyedTools()) {
      const card = state.cards.get(key);
      if (!card) continue;
      card.hidden = !matches(view, tokens);
      if (!card.hidden) visible += 1;
    }
    let empty = root.querySelector(':scope > .no-results');
    const showEmpty = state.tools.length > 0 && visible === 0;
    if (showEmpty && !empty) {
      empty = el('div', { className: 'no-results' },
        el('h2', { text: 'No matching tools' }),
        el('p', { text: 'Try fewer words, an author, or a status such as ready.' }));
      root.append(empty);
    } else if (!showEmpty) {
      empty?.remove();
    }
    if (tokens.length) announce(`${visible} of ${state.tools.length} tools match`);
  }

  // Replaces only cards whose view changed, keeping keyboard focus on the
  // same control when its card is rebuilt.
  function render() {
    if (state.tools.length === 0) {
      state.cards.clear();
      state.signatures.clear();
      state.details?.dialog.close();
      if (!root.querySelector(':scope > .empty-state')) root.replaceChildren(emptyState());
      return;
    }
    root.querySelector(':scope > .empty-state')?.remove();
    banner.remove();
    const entries = keyedTools();
    const seen = new Set();
    let previous = null;
    for (const { key, view, isCanonical } of entries) {
      seen.add(key);
      const signature = JSON.stringify([view, isCanonical && Boolean(catalog.record('tool', view.id))]);
      let card = state.cards.get(key);
      if (!card || (state.signatures.get(key) !== signature && !state.pending.has(view.id))) {
        const next = renderCard(view, key, isCanonical);
        if (card) {
          const focused = card.contains(document.activeElement)
            ? (document.activeElement.dataset.toolAction ?? document.activeElement.getAttribute('href'))
            : null;
          card.replaceWith(next);
          if (focused) {
            next.querySelector(`[data-tool-action="${CSS.escape(focused)}"], [href="${CSS.escape(focused)}"]`)?.focus({ preventScroll: true });
          }
        }
        card = next;
        state.cards.set(key, card);
        state.signatures.set(key, signature);
      }
      const expected = previous ? previous.nextElementSibling : root.firstElementChild;
      if (expected !== card) root.insertBefore(card, expected);
      previous = card;
    }
    for (const [key, card] of state.cards) {
      if (seen.has(key)) continue;
      card.remove();
      state.cards.delete(key);
      state.signatures.delete(key);
    }
    applyFilter();
    const open = state.details;
    const current = open && entries.find((entry) => entry.key === open.key);
    if (current && open.dialog.open && state.signatures.get(open.key) !== open.signature) {
      open.signature = state.signatures.get(open.key);
      open.body.replaceChildren(...detailsContent(current.view, current.isCanonical));
    } else if (open && !current) open.dialog.close();
  }

  async function refresh() {
    window.clearTimeout(state.timer);
    try {
      const payload = await requestJson('/api/tools');
      state.tools = list(payload.tools).filter((view) => view && typeof view.id === 'string');
      state.loaded = true;
      setCount(state.tools.length);
      render();
    } catch (error) {
      if (!state.loaded) {
        root.replaceChildren(errorState(error));
        root.setAttribute('aria-busy', 'false');
        return;
      }
      // Keep the last known cards; the next poll retries.
      banner.textContent = `Lost contact with vosu · retrying (${errorText(error)})`;
      if (!banner.isConnected) root.prepend(banner);
    } finally {
      if (state.loaded) root.setAttribute('aria-busy', 'false');
    }
    if (document.visibilityState === 'visible') state.timer = window.setTimeout(refresh, POLL_MS);
  }

  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'visible' && state.loaded) refresh();
    else window.clearTimeout(state.timer);
  });

  function withTheme(url) {
    const target = new URL(url);
    const fragment = new URLSearchParams(target.hash.slice(1));
    if (!fragment.has('theme')) {
      fragment.set('theme', currentTheme());
      target.hash = fragment.toString();
    }
    return target.href;
  }

  async function launchTarget(view) {
    const { url } = await requestJson(api(view.id, '/launch'), {
      method: 'POST',
      body: JSON.stringify({ theme: currentTheme() }),
    });
    const absolute = absoluteHttpUrl(url);
    if (!absolute) throw new Error('vosu returned an invalid tool address');
    return withTheme(absolute);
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
        ...declared.map((id) => `• ${formatCapability(id)}`),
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
      await requestJson(api(view.id, `/${action}`), { method: 'POST' });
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
    else if (action === 'details') openDetails(view, entry.key, isCanonical);
    else if (action === 'settings' && isCanonical && statusOf(view) !== 'invalid') {
      openToolSettings(view.id, view.name || view.id);
    } else if (action === 'catalog-uninstall' && isCanonical) {
      const record = catalog.record('tool', view.id);
      if (record) catalog.uninstall(record, view.name || view.id);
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
