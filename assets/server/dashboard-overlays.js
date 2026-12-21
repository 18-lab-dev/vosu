// Overlays page list (docs/architecture/dashboard-ux.md): search, the
// All / Needs attention / Pinned chips, sort (pinned first, then folder
// order, name or author), Grid/List view and lazy live previews. The cards
// are the overlay host's server-rendered markup; this module only hides,
// orders and styles them, so a live preview frame is never rebuilt.
import { mountLeftovers } from './dashboard-catalog-flow.js';
import { arrange, byName, createListToolbar } from './dashboard-list.js';

export function normalizeSearchText(value) {
  return String(value ?? '').replace(/[^\p{Alphabetic}\p{N}\s]/gu, '').toLowerCase();
}

// Mirrors the server's catalog query rules in src/runtime/render.rs.
export function queryTokens(query) {
  const tokens = [];
  for (const word of normalizeSearchText(query).split(/\s+/)) {
    if (!word) continue;
    const token = word === 'sc' ? 'streamcompanion' : word;
    if (!tokens.includes(token)) tokens.push(token);
  }
  return tokens;
}

// Every word must match (name and nickname, author, or a client), like the
// server's catalog search and the Tools and Settings filters.
function cardMatches(card, tokens) {
  if (tokens.length === 0) return true;
  const name = normalizeSearchText(`${card.dataset.counterName ?? ''} ${card.dataset.counterNickname ?? ''}`);
  const author = normalizeSearchText(card.dataset.counterAuthor);
  const compatible = (card.dataset.counterCompatible ?? '').split(',').filter(Boolean).map(normalizeSearchText);
  return tokens.every((token) => name.includes(token)
    || author.includes(token)
    || (token !== 'vosu' && compatible.some((value) => value.includes(token))));
}

function needsAttention(card) {
  return card.classList.contains('is-updatable') || card.classList.contains('is-broken');
}

// The address of a preview frame, loaded or still waiting to be.
export function frameSource(frame) {
  return frame?.getAttribute('src') || frame?.dataset.src || '';
}

// Defers every preview frame in `root` (a parsed list, not yet in the page):
// each gets its address only when its card first nears the viewport, so a
// list of forty overlays does not start forty live documents at once.
export function deferPreviews(root) {
  root.querySelectorAll('.preview-stage iframe[src]').forEach((frame) => {
    frame.dataset.src = frame.getAttribute('src');
    frame.removeAttribute('src');
  });
}

const lazyFrames = typeof IntersectionObserver === 'function'
  ? new IntersectionObserver((entries) => {
    for (const entry of entries) {
      if (!entry.isIntersecting) continue;
      const frame = entry.target;
      lazyFrames.unobserve(frame);
      if (!frame.getAttribute('src') && frame.dataset.src) frame.setAttribute('src', frame.dataset.src);
    }
  }, { rootMargin: '200px 0px' })
  : null;

function loadPreviewsWhenVisible(root) {
  root.querySelectorAll('.preview-stage iframe[data-src]:not([src])').forEach((frame) => {
    if (lazyFrames) lazyFrames.observe(frame);
    else frame.setAttribute('src', frame.dataset.src);
  });
}

// Scales a stage to the overlay's declared size inside its container. Cards
// never magnify a preview (its pixel size stays meaningful); the enlarged
// view may, up to its stage's maxScale.
export function fitPreview(stage) {
  const width = Number(stage.dataset.previewWidth);
  const height = Number(stage.dataset.previewHeight);
  const iframe = stage.querySelector('iframe');
  const container = stage.parentElement;
  if (!iframe || !container || !(width > 0) || !(height > 0)) return;
  const style = window.getComputedStyle(container);
  const availableWidth = container.clientWidth - Number.parseFloat(style.paddingLeft) - Number.parseFloat(style.paddingRight);
  const availableHeight = container.clientHeight - Number.parseFloat(style.paddingTop) - Number.parseFloat(style.paddingBottom);
  if (!(availableWidth > 0) || !(availableHeight > 0)) return;
  const scale = Math.min(Number(stage.dataset.maxScale) || 1, availableWidth / width, availableHeight / height);
  let chip = container.querySelector('.preview-scale');
  if (!chip) {
    chip = document.createElement('span');
    chip.className = 'preview-scale';
    container.append(chip);
  }
  chip.hidden = scale >= 1;
  chip.textContent = `${Math.round(scale * 100)}%`;
  stage.style.width = `${width * scale}px`;
  stage.style.height = `${height * scale}px`;
  iframe.style.transform = `scale(${scale})`;
}

export const previewObserver = typeof ResizeObserver === 'function'
  ? new ResizeObserver((entries) => {
    for (const entry of entries) {
      const stage = entry.target.querySelector('.preview-stage[data-preview-width]');
      if (stage) fitPreview(stage);
    }
  })
  : null;

export function observePreviews(root = document) {
  root.querySelectorAll('.preview-stage[data-preview-width]').forEach((stage) => {
    fitPreview(stage);
    if (stage.parentElement) previewObserver?.observe(stage.parentElement);
  });
  loadPreviewsWhenVisible(root);
}

// Mounts the toolbar above `results` and returns the list controller.
// `pinnedIds()` is the pin order; `afterChange()` runs after cards were
// shown, hidden or moved (keyboard grid refresh). What removed overlays left
// behind is listed below the cards.
export function mountOverlayList({ results, searchInput, pinnedIds, announce, afterChange, requestJson, notify, errorText }) {
  const cards = () => Array.from(results.querySelectorAll(':scope > .counter-card[data-overlay-id]'));
  const toolbar = createListToolbar({
    page: 'overlays',
    noun: 'overlays',
    filters: [{ key: 'all', label: 'All' }, { key: 'attention', label: 'Needs attention' }, { key: 'pinned', label: 'Pinned' }],
    sorts: [{ key: 'pinned', label: 'Pinned, then folder' }, { key: 'name', label: 'Name' }, { key: 'author', label: 'Author' }],
    views: ['grid', 'list'],
    defaultView: 'grid',
    onChange: () => { applyView(); order(); filter(); },
  });
  results.before(toolbar.element);
  const leftovers = mountLeftovers({ kind: 'overlay', requestJson, notify, errorText });
  results.after(leftovers.element);

  function applyView() {
    results.dataset.view = toolbar.state.view;
  }

  // Pinned cards first, in pin order; the rest by the chosen sort, with the
  // overlay host's order (captured once per load) as the tiebreak.
  function order() {
    const all = cards();
    all.forEach((card, index) => { card.dataset.listOrder ??= String(index); });
    const pins = pinnedIds();
    const pinned = new Set(pins);
    const byId = new Map(all.map((card) => [card.dataset.overlayId, card]));
    const host = (a, b) => Number(a.dataset.listOrder) - Number(b.dataset.listOrder);
    const compare = {
      pinned: host,
      name: (a, b) => byName(a.dataset.counterTitle ?? '', b.dataset.counterTitle ?? '') || host(a, b),
      author: (a, b) => byName(a.dataset.counterAuthor || '\uffff', b.dataset.counterAuthor || '\uffff') || host(a, b),
    }[toolbar.state.sort] ?? host;
    const rest = all.filter((card) => !pinned.has(card.dataset.overlayId)).sort(compare);
    // Cards move to the front; a no-results note or empty state stays after them.
    arrange(results, [...pins.map((id) => byId.get(id)).filter(Boolean), ...rest]);
  }

  function filter() {
    const tokens = queryTokens(searchInput?.value ?? '');
    const pinned = new Set(pinnedIds());
    const all = cards();
    const counts = { all: all.length, attention: 0, pinned: 0 };
    let visible = 0;
    for (const card of all) {
      const attention = needsAttention(card);
      const isPinned = pinned.has(card.dataset.overlayId);
      if (attention) counts.attention += 1;
      if (isPinned) counts.pinned += 1;
      const show = cardMatches(card, tokens)
        && (toolbar.state.filter === 'all' || (toolbar.state.filter === 'attention' ? attention : isPinned));
      if (card.hidden === show) card.hidden = !show;
      if (show) visible += 1;
    }
    toolbar.setCounts(counts);
    toolbar.setSummary(visible, all.length);
    toolbar.element.hidden = all.length === 0;
    const showEmpty = all.length > 0 && visible === 0;
    let empty = results.querySelector(':scope > .no-results');
    if (showEmpty && !empty) {
      empty = document.createElement('div');
      empty.className = 'no-results';
      const heading = document.createElement('h2');
      heading.textContent = 'No matching overlays';
      const hint = document.createElement('p');
      hint.textContent = tokens.length
        ? 'Try fewer words, an author, or a client such as tosu.'
        : 'Nothing in this view. Choose All to see every overlay.';
      empty.append(heading, hint);
      results.append(empty);
    } else if (!showEmpty) {
      empty?.remove();
    }
    afterChange?.();
    if (tokens.length || toolbar.state.filter !== 'all') announce?.(`${visible} of ${all.length} overlays shown`);
  }

  applyView();
  return {
    // A new list (load, rescan, delete): order, filter and start watching.
    refresh() { order(); filter(); observePreviews(results); leftovers.load(); },
    order() { order(); filter(); },
    filter,
  };
}

// Available page: chips by what each entry offers (Updates, Not installed,
// Installed, Official), and Grid/List. Community cards encode their status
// in classes. The search itself stays server-side (homepage.js runSearch);
// this re-filters whatever cards the listing currently holds.
export function mountAvailableList({ results, announce, afterChange }) {
  const toolbar = createListToolbar({
    page: 'available',
    noun: 'overlays',
    filters: [{ key: 'all', label: 'All' }, { key: 'update', label: 'Updates' }, { key: 'install', label: 'Not installed' },
      { key: 'installed', label: 'Installed' }, { key: 'official', label: 'Official' }],
    sorts: [],
    views: ['grid', 'list'],
    defaultView: 'grid',
    onChange: () => { results.dataset.view = toolbar.state.view; filter(); },
  });
  results.before(toolbar.element);
  results.dataset.view = toolbar.state.view;
  const cards = () => Array.from(results.querySelectorAll(':scope > .counter-card'));
  function filter() {
    const all = cards();
    const counts = { all: all.length, update: 0, install: 0, installed: 0, official: 0 };
    let visible = 0;
    for (const card of all) {
      const state = card.dataset.catalogState ?? (
        card.classList.contains('is-updatable') ? 'update' :
          card.classList.contains('is-installed') ? 'installed' : 'install'
      );
      const official = card.dataset.official === 'true';
      counts[state] += 1;
      if (official) counts.official += 1;
      const { filter: chip } = toolbar.state;
      const show = chip === 'all' || (chip === 'official' ? official : state === chip);
      if (card.hidden === show) card.hidden = !show;
      if (show) visible += 1;
    }
    toolbar.setCounts(counts);
    toolbar.setSummary(visible, all.length);
    if (toolbar.state.filter !== 'all') announce?.(`${visible} of ${all.length} overlays shown`);
    afterChange?.();
  }
  return { filter };
}
