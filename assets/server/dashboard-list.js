// Shared list machinery for the Overlays, Tools and Plugins pages
// (docs/architecture/dashboard-ux.md): the toolbar of filter chips with
// counts, sort and Grid/List view; the row overflow menu; and keyed rendering
// that rebuilds only rows whose own data changed. Every server string is
// written with textContent or as an attribute value.

import { showModal } from './homepage-settings.js';

export function el(tag, { className, text, attrs } = {}, ...children) {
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

const PACKAGE_PAGE = { plugin: '/plugins', tool: '/tools', overlay: '/' };
// The rendered row or card of a package on its own page.
const PACKAGE_ITEM = {
  plugin: (id) => `section.plugins .plugin-row[data-plugin-id="${CSS.escape(id)}"]`,
  tool: (id) => `#tools-root > .tool-card[data-tool-id="${CSS.escape(id)}"]`,
  overlay: (id) => `.counter-card[data-overlay-package="${CSS.escape(id)}"]`,
};
const USER_KINDS = [
  { kind: 'plugin', one: 'plugin', many: 'plugins', title: 'Plugins' },
  { kind: 'tool', one: 'tool', many: 'tools', title: 'Tools' },
  { kind: 'overlay', one: 'overlay', many: 'overlays', title: 'Overlays' },
];
const DEPENDENCY_STATES = { running: 'Running', disabled: 'Disabled', missing: 'Missing' };

export function packageLink(kind, id) {
  return `${PACKAGE_PAGE[kind]}?focus=${encodeURIComponent(id)}`;
}

function revealPackage(target) {
  const group = target.closest('details.plugins-bundled');
  if (group) group.open = true;
  if (!target.hasAttribute('tabindex')) target.tabIndex = -1;
  target.focus({ preventScroll: true });
  target.scrollIntoView({ block: 'nearest' });
}

// List contents arrive after the shell loads, so a native hash jump would
// run before its destination exists. Focus the rendered item once instead.
export function focusPackage(root, attribute) {
  const id = new URLSearchParams(location.search).get('focus');
  if (!id) return false;
  const target = root.querySelector(`[${attribute}="${CSS.escape(id)}"]`);
  if (!target || target.hidden) return false;
  revealPackage(target);
  return true;
}

function listOf(values) {
  return Array.isArray(values) ? values : [];
}

function counted(count, one, many) {
  return `${count} ${count === 1 ? one : many}`;
}

// `running`, `disabled` (an installed provider that is not running) or
// `missing` (nothing installed provides it; `name` is the capability id).
function dependencyState(dependency) {
  return dependency.satisfied ? 'running' : dependency.plugin_id ? 'disabled' : 'missing';
}

function knownUsers(usedBy) {
  return listOf(usedBy).filter((user) => user && PACKAGE_PAGE[user.kind]);
}

// One quiet line under a row: an unmet requirement stays visible as a
// warning, everything else is counted (one entry is named) on a button
// that opens the details drawer, where each entry is listed and linked.
// Returns null when the package neither needs nor serves anything.
export function dependencySummary({ name, dependencies, usedBy, attrs = {}, onOpen }) {
  const needs = listOf(dependencies);
  const users = knownUsers(usedBy);
  if (!needs.length && !users.length) return null;
  const requires = needs.filter((dependency) => !dependency.optional);
  const optional = needs.filter((dependency) => dependency.optional);
  const parts = [];
  if (requires.length) parts.push(`Requires ${requires.length === 1 && requires[0].satisfied ? requires[0].name : requires.length}`);
  if (optional.length) parts.push(`Optional ${optional.length === 1 ? optional[0].name : optional.length}`);
  if (users.length) {
    const kinds = USER_KINDS.map(({ kind, one, many }) => [users.filter((user) => user.kind === kind).length, one, many])
      .filter(([count]) => count > 0);
    parts.push(`Used by ${users.length === 1 ? users[0].name
      : kinds.length === 1 ? counted(...kinds[0])
        : `${users.length} (${kinds.map((kind) => counted(...kind)).join(', ')})`}`);
  }
  const text = parts.join(' · ');
  const problems = requires.filter((dependency) => !dependency.satisfied).map((dependency) => {
    const state = dependencyState(dependency);
    return el('span', { className: 'package-dependencies__problem', attrs: { 'data-state': state } },
      el('span', { className: 'v-dot', attrs: { 'data-state': 'warn', 'aria-hidden': 'true' } }),
      `${DEPENDENCY_STATES[state]}: `,
      el(state === 'missing' ? 'code' : 'span', { text: dependency.name }));
  });
  const open = el('button', {
    className: 'package-dependencies__open',
    attrs: { type: 'button', 'aria-haspopup': 'dialog', 'aria-label': `${text}: details for ${name}`, 'data-row-control': 'dependencies', ...attrs },
  }, el('span', { className: 'package-dependencies__text', text }),
  el('span', { className: 'package-dependencies__chevron', text: '›', attrs: { 'aria-hidden': 'true' } }));
  if (onOpen) open.addEventListener('click', () => onOpen(open));
  return el('p', { className: 'package-dependencies' }, ...problems, open);
}

let sectionId = 0;
function dependencySection(key, label, count, ...content) {
  const id = `dependency-section-${++sectionId}`;
  return el('section', { className: 'dep-section', attrs: { 'aria-labelledby': id, 'data-section': key } },
    el('h4', { className: 'dep-section__title', attrs: { id } }, el('span', { text: label }),
      count === null ? null : el('span', { className: 'dep-section__count', text: String(count) })),
    ...content);
}

function packageAnchor(kind, id, name) {
  return el('a', {
    className: 'dep-item__name',
    text: name,
    attrs: { href: packageLink(kind, id), 'data-package-kind': kind, 'data-package-id': id },
  });
}

function dependencyItem(dependency) {
  const state = dependencyState(dependency);
  const optional = Boolean(dependency.optional);
  const capabilities = listOf(dependency.capabilities);
  // A missing entry is already named by its one capability.
  const showCapabilities = capabilities.length > 0 && !(state === 'missing' && capabilities.length === 1 && capabilities[0] === dependency.name);
  return el('li', { className: 'dep-item', attrs: { 'data-state': state, 'data-optional': String(optional) } },
    el('span', { className: 'v-dot', attrs: { 'data-state': state === 'running' ? 'ok' : optional ? 'idle' : 'warn', 'aria-hidden': 'true' } }),
    el('span', { className: 'dep-item__who' },
      dependency.plugin_id ? packageAnchor('plugin', dependency.plugin_id, dependency.name)
        : el('code', { className: 'dep-item__name', text: dependency.name }),
      dependency.plugin_id && dependency.plugin_id !== dependency.name ? el('code', { className: 'dep-item__id', text: dependency.plugin_id }) : null),
    el('span', { className: 'dep-item__state', text: DEPENDENCY_STATES[state] }),
    state === 'missing' ? el('p', { className: 'dep-item__note', text: 'No installed plugin provides this.' }) : null,
    showCapabilities ? el('details', { className: 'dep-item__caps' },
      el('summary', { text: counted(capabilities.length, 'capability', 'capabilities') }),
      el('ul', {}, ...capabilities.map((capability) => el('li', {}, el('code', { text: capability }))))) : null);
}

// The drawer's dependency sections: Requires and Optional (each provider
// with its state, id and capabilities) and Used by, grouped by kind. A
// list the API did not send is left out rather than shown as empty.
export function dependencySections({ dependencies, usedBy }) {
  const sections = [];
  if (Array.isArray(dependencies)) {
    for (const [key, optional, label] of [['requires', false, 'Requires'], ['optional', true, 'Optional']]) {
      const items = dependencies.filter((dependency) => Boolean(dependency.optional) === optional);
      if (items.length) sections.push(dependencySection(key, label, items.length, el('ul', { className: 'dep-list' }, ...items.map(dependencyItem))));
    }
    if (!dependencies.length) {
      sections.push(dependencySection('requires', 'Requires', null, el('p', { className: 'dep-section__empty', text: 'No other plugins.' })));
    }
  }
  if (Array.isArray(usedBy)) {
    const users = knownUsers(usedBy);
    const groups = USER_KINDS.map(({ kind, title }) => {
      const members = users.filter((user) => user.kind === kind).sort((a, b) => byName(a.name, b.name));
      if (!members.length) return null;
      return el('div', { className: 'dep-group', attrs: { 'data-kind': kind } },
        el('h5', { className: 'dep-group__title' }, el('span', { text: title }), el('span', { className: 'dep-section__count', text: String(members.length) })),
        el('ul', { className: 'dep-list dep-list--users' }, ...members.map((user) => el('li', { className: 'dep-user', attrs: { 'data-optional': String(Boolean(user.optional)) } },
          packageAnchor(kind, user.id, user.name),
          user.id !== user.name ? el('code', { className: 'dep-item__id', text: user.id }) : null,
          user.optional ? el('span', { className: 'dep-user__optional', text: 'Optional' }) : null))));
    }).filter(Boolean);
    sections.push(dependencySection('used-by', 'Used by', users.length,
      ...(groups.length ? groups : [el('p', { className: 'dep-section__empty', text: 'Not used by anything installed.' })])));
  }
  return sections;
}

// A side drawer (system.css .v-drawer) opened as a modal dialog. Esc, ✕
// and the backdrop close it; focus returns to `opener`, or, when a poll
// rebuilt that row meanwhile, to `restoreFocus()`. A package link whose
// item is on this page closes the drawer and focuses that item; any other
// link navigates.
let drawerId = 0;
export function openDrawer({ title, className, attrs = {}, content, opener = null, restoreFocus = () => null }) {
  const titleId = `drawer-title-${++drawerId}`;
  const dialog = el('dialog', { className: `v-drawer${className ? ` ${className}` : ''}`, attrs: { 'aria-labelledby': titleId, ...attrs } });
  const close = el('button', { className: 'v-btn v-btn--ghost v-btn--icon', text: '✕', attrs: { type: 'button', 'aria-label': 'Close details' } });
  const body = el('div', { className: 'v-drawer__body' }, ...content);
  dialog.append(el('header', { className: 'v-drawer__head' }, el('h3', { text: title, attrs: { id: titleId } }), close), body);
  let reveal = null;
  close.addEventListener('click', () => dialog.close());
  dialog.addEventListener('click', (event) => {
    if (event.target === dialog) {
      dialog.close();
      return;
    }
    const link = event.target.closest('a[data-package-kind]');
    if (!link || event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
    const { packageKind: kind, packageId: id } = link.dataset;
    if (location.pathname !== PACKAGE_PAGE[kind]) return;
    const target = document.querySelector(PACKAGE_ITEM[kind](id));
    if (!target || target.closest('[hidden]')) return;
    event.preventDefault();
    reveal = target;
    dialog.close();
  });
  dialog.addEventListener('close', () => {
    dialog.remove();
    if (reveal) revealPackage(reveal);
    else (opener?.isConnected ? opener : restoreFocus())?.focus({ preventScroll: true });
  }, { once: true });
  document.body.append(dialog);
  showModal(dialog);
  close.focus();
  return { dialog, body };
}

function stored(key) {
  try { return window.localStorage.getItem(key); } catch (_error) { return null; }
}

function store(key, value) {
  try { window.localStorage.setItem(key, value); } catch (_error) { /* Blocked storage keeps defaults. */ }
}

export function tokensOf(query) {
  return String(query ?? '').toLocaleLowerCase().split(/\s+/).filter(Boolean);
}

let menuId = 0;

// A ⋯ button and its popover menu. `items` are `{ label, describe, danger,
// attrs, run }`; an item without `run` is left to a delegated handler (its
// `attrs` name the action). Returns null when there is nothing to offer.
export function rowMenu(label, items) {
  const entries = items.filter(Boolean);
  if (!entries.length) return null;
  const id = `row-menu-${++menuId}`;
  const toggle = el('button', {
    className: 'icon-button card-menu-toggle',
    text: '⋯',
    attrs: { type: 'button', popovertarget: id, 'aria-haspopup': 'menu', 'aria-label': label, title: 'More actions', 'data-row-control': 'menu' },
  });
  const menu = el('div', { className: 'card-menu', attrs: { id, popover: 'auto', role: 'menu', 'aria-label': label } });
  for (const item of entries) {
    if (item.separator) { menu.append(el('hr')); continue; }
    const button = el('button', {
      className: item.danger ? 'card-menu__danger' : undefined,
      text: item.label,
      attrs: { type: 'button', role: 'menuitem', 'aria-label': item.describe, ...item.attrs },
    });
    button.addEventListener('click', () => {
      menu.hidePopover?.();
      toggle.focus({ preventScroll: true });
      item.run?.(toggle);
    });
    menu.append(button);
  }
  return el('div', { className: 'row-menu' }, toggle, menu);
}

// Chips, sort and view for one page. `filters` are `{ key, label }` (the
// first is "All"), `sorts` `{ key, label }`, `views` a list of view keys or
// null. Sort and view are remembered per page; the filter is not, so a
// reload never hides something that needs attention.
export function createListToolbar({ page, noun, filters, sorts, views = null, defaultView, onChange }) {
  const sortKey = `vosu.sort.${page}.v1`;
  const viewKey = `vosu.view.${page}.v1`;
  const state = {
    filter: filters[0].key,
    sort: sorts.some(({ key }) => key === stored(sortKey)) ? stored(sortKey) : sorts[0]?.key ?? null,
    view: views?.includes(stored(viewKey)) ? stored(viewKey) : (defaultView ?? views?.[0] ?? null),
  };
  const chips = new Map();
  const chipGroup = el('div', { className: 'list-chips', attrs: { role: 'group', 'aria-label': `Filter ${noun}` } });
  for (const { key, label } of filters) {
    const count = el('span', { className: 'list-chip__count' });
    const chip = el('button', {
      className: 'list-chip',
      attrs: { type: 'button', 'data-filter': key, 'aria-pressed': String(key === state.filter) },
    }, el('span', { text: label }), count);
    chip.addEventListener('click', () => setFilter(key));
    chips.set(key, { chip, count, label });
    chipGroup.append(chip);
  }
  const summary = el('p', { className: 'list-summary' });
  const sort = el('select', { className: 'list-sort__select', attrs: { 'aria-label': `Sort ${noun}` } });
  for (const { key, label } of sorts) sort.add(new Option(label, key));
  sort.value = state.sort;
  sort.addEventListener('change', () => {
    state.sort = sort.value;
    store(sortKey, state.sort);
    onChange(state);
  });
  // A list in its source's own order (Available) offers no sort.
  const controls = el('div', { className: 'list-controls' },
    sorts.length > 1 ? el('label', { className: 'list-sort' }, el('span', { text: 'Sort' }), sort) : null);
  const viewButtons = new Map();
  if (views) {
    const group = el('div', { className: 'v-seg list-view', attrs: { role: 'group', 'aria-label': 'View' } });
    for (const view of views) {
      const button = el('button', {
        text: view === 'grid' ? 'Grid' : 'List',
        attrs: { type: 'button', 'data-view': view, 'aria-pressed': String(view === state.view) },
      });
      button.addEventListener('click', () => {
        state.view = view;
        store(viewKey, view);
        for (const [key, control] of viewButtons) control.setAttribute('aria-pressed', String(key === view));
        onChange(state);
      });
      viewButtons.set(view, button);
      group.append(button);
    }
    controls.append(group);
  }
  const element = el('div', { className: 'list-toolbar', attrs: { 'data-list': page } }, chipGroup, summary, controls);

  function setFilter(key) {
    if (!chips.has(key)) return;
    state.filter = key;
    for (const [name, { chip }] of chips) chip.setAttribute('aria-pressed', String(name === key));
    chips.get(key).chip.hidden = false;
    onChange(state);
  }

  return {
    element,
    state,
    setFilter,
    // Chips with nothing to show are hidden, except All and the active one.
    setCounts(counts) {
      for (const [key, { chip, count }] of chips) {
        const value = counts[key] ?? 0;
        const text = String(value);
        if (count.textContent !== text) count.textContent = text;
        chip.hidden = key !== filters[0].key && key !== state.filter && value === 0;
        chip.dataset.empty = String(value === 0);
      }
    },
    setSummary(shown, total) {
      const narrowed = shown !== total;
      const text = narrowed ? `Showing ${shown} of ${total} ${noun}` : '';
      if (summary.textContent !== text) summary.textContent = text;
    },
  };
}

// Places `nodes` as the children of `container` in order, moving only those
// out of place (a moved iframe would reload).
export function arrange(container, nodes, { after = null } = {}) {
  let previous = after;
  for (const node of nodes) {
    const expected = previous ? previous.nextElementSibling : container.firstElementChild;
    if (expected !== node) {
      if (typeof container.moveBefore === 'function' && node.isConnected && node.parentElement === container) {
        try { container.moveBefore(node, expected); previous = node; continue; } catch (_error) { /* Fall back. */ }
      }
      container.insertBefore(node, expected);
    }
    previous = node;
  }
}

// Keyed rows: `entries` are `{ key, signature, render }`. A row is rebuilt
// only when its signature changed (and `keep(key)` does not hold it, e.g.
// while an action on it is pending); focus stays on the same control.
export function syncRows(cache, entries, { keep = () => false } = {}) {
  const seen = new Set();
  const nodes = entries.map(({ key, signature, render }) => {
    seen.add(key);
    const cached = cache.get(key);
    if (cached && (cached.signature === signature || keep(key))) return cached.node;
    const node = render();
    if (cached) {
      const active = cached.node.contains(document.activeElement) ? document.activeElement : null;
      const control = active?.dataset.rowControl ?? active?.dataset.toolAction ?? active?.dataset.pluginAction;
      cached.node.replaceWith(node);
      if (control) {
        node.querySelector(`[data-row-control="${CSS.escape(control)}"], [data-tool-action="${CSS.escape(control)}"], [data-plugin-action="${CSS.escape(control)}"]`)
          ?.focus({ preventScroll: true });
      }
    }
    cache.set(key, { node, signature });
    return node;
  });
  for (const [key, { node }] of cache) {
    if (seen.has(key)) continue;
    node.remove();
    cache.delete(key);
  }
  return nodes;
}

// Name order for rows, ignoring case and accents.
const collator = new Intl.Collator(undefined, { sensitivity: 'base', numeric: true });
export function byName(a, b) {
  return collator.compare(a, b);
}
