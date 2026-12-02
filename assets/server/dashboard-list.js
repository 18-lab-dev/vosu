// Shared list machinery for the Overlays, Tools and Plugins pages
// (docs/architecture/dashboard-ux.md): the toolbar of filter chips with
// counts, sort and Grid/List view; the row overflow menu; and keyed rendering
// that rebuilds only rows whose own data changed. Every server string is
// written with textContent or as an attribute value.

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
