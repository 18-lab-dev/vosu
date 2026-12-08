// Content the dashboard's page shells do not carry (A7.1): the overlay lists
// come from the overlay host's search fragment, Settings values from core's
// `GET /api/settings` (SettingsView) and the update notice from
// `DashboardStatus.update`. Every value is written through the DOM, never
// spliced into markup.

import { deferPreviews } from './dashboard-overlays.js';
import { dependencySections, dependencySummary, focusPackage, openDrawer } from './dashboard-list.js';

const copiedTimers = new WeakMap();
const copiedIdleLabels = new WeakMap();
const followedOverlayLists = new WeakSet();

export async function copyText(value) {
  const text = String(value ?? '');
  if (navigator.clipboard?.writeText) {
    await navigator.clipboard.writeText(text);
    return;
  }
  const previousFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
  const host = [...document.querySelectorAll('dialog[open]')].at(-1) ?? document.body;
  const temporary = document.createElement('textarea');
  temporary.value = text;
  temporary.setAttribute('readonly', '');
  temporary.style.position = 'fixed';
  temporary.style.left = '-10000px';
  host.appendChild(temporary);
  try {
    temporary.focus({ preventScroll: true });
    temporary.select();
    temporary.setSelectionRange(0, temporary.value.length);
    if (!document.execCommand('copy')) {
      throw new Error('clipboard copy was rejected');
    }
  } finally {
    temporary.remove();
    if (previousFocus?.isConnected) previousFocus.focus({ preventScroll: true });
  }
}

function cardDependencies(card) {
  try {
    return JSON.parse(card.dataset.dependencies ?? '[]');
  } catch (_error) {
    return [];
  }
}

// An installed overlay card's dependency button opens its drawer. Delegated
// from the document, because a cleared search restores the list from markup.
document.addEventListener('click', (event) => {
  const control = event.target instanceof Element ? event.target.closest('[data-action="overlay-dependencies"]') : null;
  const card = control?.closest('.counter-card');
  if (!card) return;
  const folder = card.dataset.overlayId;
  openDrawer({
    title: card.dataset.counterTitle || folder,
    className: 'overlay-dependencies',
    content: dependencySections({ dependencies: cardDependencies(card) }),
    opener: control,
    restoreFocus: () => document.querySelector(`.counter-card[data-overlay-id="${CSS.escape(folder)}"] [data-action="overlay-dependencies"]`),
  });
});

// Briefly updates a copy button's visible label and visual state (`Copied`)
// without clobbering sibling elements inside `.counter-card__url`.
export function flashCopied(button, { label = 'Copied', durationMs = 1500 } = {}) {
  if (!button) return;
  const target = button.querySelector('.counter-card__url-action') ?? button;
  if (!copiedIdleLabels.has(target)) copiedIdleLabels.set(target, target.textContent ?? '');
  const previous = copiedTimers.get(button);
  if (previous) window.clearTimeout(previous);
  target.textContent = label;
  button.dataset.copied = 'true';
  const timer = window.setTimeout(() => {
    copiedTimers.delete(button);
    const idle = copiedIdleLabels.get(target);
    if (idle !== undefined) target.textContent = idle;
    delete button.dataset.copied;
  }, durationMs);
  copiedTimers.set(button, timer);
}

// Same markup as the overlay host's empty state (INSTALLED_EMPTY_STATE).
export function createInstalledEmptyState() {
  const empty = document.createElement('div');
  empty.className = 'empty-state';
  const heading = document.createElement('h2');
  heading.textContent = 'No overlays yet';
  const text = document.createElement('p');
  text.textContent = 'Install one, or copy an overlay folder into the overlays folder.';
  const actions = document.createElement('div');
  actions.className = 'counter-actions';
  const link = document.createElement('a');
  link.className = 'button button-primary';
  link.href = '/available';
  link.textContent = 'Browse available overlays';
  const open = document.createElement('button');
  open.type = 'button';
  open.className = 'button';
  open.dataset.action = 'open-overlays-root';
  open.textContent = 'Open overlays folder';
  actions.append(link, open);
  empty.append(heading, text, actions);
  return empty;
}

function alertState(title, message, actions) {
  const state = document.createElement('div');
  state.className = 'empty-state';
  state.setAttribute('role', 'alert');
  const heading = document.createElement('h2');
  heading.textContent = title;
  const text = document.createElement('p');
  text.textContent = message;
  const row = document.createElement('div');
  row.className = 'counter-actions';
  row.append(...actions);
  state.append(heading, text, row);
  return state;
}

function retryLink(href) {
  const link = document.createElement('a');
  link.className = 'button button-primary';
  link.href = href;
  link.textContent = 'Retry';
  return link;
}

// Card frames and copied browser-source URLs that are origin-relative point
// at the overlay listener, never at this dashboard.
function absolutizeOverlayUrls(root, overlayOrigin) {
  if (!overlayOrigin) return;
  const relative = (value) => typeof value === 'string' && value.startsWith('/') && !value.startsWith('//');
  root.querySelectorAll('iframe[src]').forEach((frame) => {
    const src = frame.getAttribute('src');
    if (relative(src)) frame.setAttribute('src', new URL(src, overlayOrigin).href);
  });
  root.querySelectorAll('[data-copy-value]').forEach((element) => {
    if (relative(element.dataset.copyValue)) element.dataset.copyValue = new URL(element.dataset.copyValue, overlayOrigin).href;
    if (element.dataset.copyLabel?.toLowerCase() === 'url' && element.dataset.copyValue) {
      element.title = `${element.dataset.copyValue} · Shift+Click to open in a new tab`;
    }
  });
  root.querySelectorAll('[data-action="open-url"][data-url]').forEach((element) => {
    if (relative(element.dataset.url)) element.dataset.url = new URL(element.dataset.url, overlayOrigin).href;
  });
}

// Replaces only the community listing inside `#counter-results` on Available,
// keeping official catalog-v2 cards and the live `.catalog-notice` untouched.
export function setCommunityResults(results, ...nodes) {
  for (const child of [...results.children]) {
    if (child.matches('.catalog-card--source, .catalog-notice')) continue;
    child.remove();
  }
  results.append(...nodes);
}

// Resolves to `{ count, html }` where `count` is the number of cards shown
// (or null when the list could not be read) and `html` is the community markup.
export async function loadOverlayList({ results, source, csrf, overlayOrigin, emptyState }) {
  if (!results) return { count: null, html: '' };
  results.setAttribute('aria-busy', 'true');
  const place = (...nodes) => (source === 'available' ? setCommunityResults(results, ...nodes) : results.replaceChildren(...nodes));
  try {
    const response = await fetch(`/api/counters/search/?source=${source === 'available' ? 'available' : 'installed'}`, {
      headers: { Accept: 'text/html', 'X-Vosu-CSRF': csrf },
    });
    const html = await response.text();
    if (!response.ok) {
      const message = new DOMParser().parseFromString(html, 'text/html').body.textContent?.trim();
      throw new Error(message || `the list returned ${response.status}`);
    }
    const template = document.createElement('template');
    template.innerHTML = html;
    const count = [...template.content.children].filter((element) => element.matches('.counter-card')).length;
    absolutizeOverlayUrls(template.content, overlayOrigin);
    if (source !== 'available') {
      deferPreviews(template.content);
      for (const card of template.content.querySelectorAll('[data-dependencies]')) {
        const summary = dependencySummary({
          name: card.dataset.counterTitle || card.dataset.overlayId,
          dependencies: cardDependencies(card),
          attrs: { 'data-action': 'overlay-dependencies' },
        });
        const identity = card.querySelector('.counter-card__identity');
        if (summary && identity) identity.insertBefore(summary, identity.querySelector(':scope > .counter-card__chips'));
      }
    }
    if (count > 0) {
      place(template.content);
      if (source !== 'available' && !followedOverlayLists.has(results)
          && focusPackage(results, 'data-overlay-package')) {
        followedOverlayLists.add(results);
      }
    } else if (source === 'available') {
      const hasCatalog = results.querySelectorAll(':scope > .catalog-card--source').length > 0;
      if (hasCatalog) {
        place();
      } else {
        const done = document.createElement('div');
        done.className = 'empty-state';
        done.innerHTML = '<h2>Everything is installed</h2><a class="button" href="/">View installed overlays</a>';
        place(done);
      }
    } else {
      place(emptyState());
    }
    const communityHtml = source === 'available'
      ? [...results.children].filter((child) => !child.matches('.catalog-card--source, .catalog-notice')).map((child) => child.outerHTML).join('')
      : results.innerHTML;
    return { count, html: communityHtml };
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    if (source === 'available') {
      const alert = alertState("Couldn't reach the community catalog", message, [retryLink('/available')]);
      alert.classList.add('catalog-unavailable');
      place(alert);
    } else {
      const open = document.createElement('button');
      open.type = 'button';
      open.className = 'button';
      open.dataset.action = 'open-overlays-root';
      open.textContent = 'Open overlays folder';
      place(alertState("Couldn't read the overlays folder", message, [retryLink('/'), open]));
    }
    const communityHtml = source === 'available'
      ? [...results.children].filter((child) => !child.matches('.catalog-card--source, .catalog-notice')).map((child) => child.outerHTML).join('')
      : results.innerHTML;
    return { count: null, html: communityHtml };
  } finally {
    results.setAttribute('aria-busy', 'false');
  }
}

const MANAGED_UPDATES = 'Updates are managed by your Linux package manager; automatic updates are disabled.';

// Fills the server-rendered form from one SettingsView. A key the view does
// not carry keeps an empty control rather than an invented default.
export function fillSettings(form, view) {
  const values = view?.values && typeof view.values === 'object' ? view.values : {};
  form.querySelectorAll('[data-id]').forEach((control) => {
    const id = control.dataset.id;
    if (!Object.hasOwn(values, id)) return;
    const value = values[id];
    if (control.type === 'checkbox') control.checked = value === true;
    else if (id === 'ALLOWED_IPS') control.value = String(value).split(',').map((entry) => entry.trim()).filter(Boolean).join('\n');
    else control.value = String(value ?? '');
  });
  if (view?.updates_externally_managed === true) {
    const update = form.querySelector('[data-id="ENABLE_AUTOUPDATE"]');
    if (update) update.disabled = true;
    const description = form.querySelector('#setting-ENABLE_AUTOUPDATE-description');
    if (description) description.textContent = MANAGED_UPDATES;
  }
  form.inert = false;
  form.removeAttribute('aria-busy');
}

// Resolves once the form is filled, or after it was replaced by an alert
// (the form is removed then, so nothing initializes or saves stale values).
export async function loadRuntimeSettings({ form, requestJson, errorText }) {
  if (!form) return;
  try {
    fillSettings(form, await requestJson('/api/settings'));
  } catch (error) {
    form.replaceWith(alertState("Couldn't load settings", errorText(error), [retryLink('/settings')]));
  }
}

function httpUrl(value) {
  try {
    const url = new URL(String(value));
    return url.protocol === 'http:' || url.protocol === 'https:' ? url.href : null;
  } catch (_error) {
    return null;
  }
}

// Shows `DashboardStatus.update` once per version. "Later" (the stored
// dismissed version) hides the notice; the status strip keeps a way back.
// Manual checks pass `{ force: true }` to surface the notice immediately.
export function applyUpdateNotice(update, dismissedVersion, { force = false } = {}) {
  const notice = document.querySelector('#update-notice');
  const chip = document.querySelector('.status-update');
  const version = typeof update?.version === 'string' ? update.version.trim() : '';
  if (!notice || !chip || !version || (!force && notice.dataset.version === version)) return;
  const major = update.major === true;
  notice.dataset.version = version;
  notice.dataset.major = String(major);
  document.querySelectorAll('[data-role="new-version"]').forEach((element) => { element.textContent = version; });
  notice.querySelector(':scope > .update-notice__copy').hidden = major;
  notice.querySelector('.update-notice__major').hidden = !major;
  const link = notice.querySelector('[data-role="release-url"]');
  const href = major ? httpUrl(update.release_url) : null;
  if (href) link.href = href;
  else link.removeAttribute('href');
  chip.hidden = false;
  notice.hidden = !force && dismissedVersion === version;
}
