// Catalog v2 dashboard helpers shared by the Overlays, Available, Tools and
// Settings pages. Every catalog request goes to the dashboard-only
// `/api/catalog/*` routes (docs/v2/catalog-v2.md "API placement"); writes
// carry the page's X-Vosu-CSRF header through `requestJson`.
export { mountCatalogSources } from './dashboard-catalog-sources.js';
export { mountCatalogOverlays } from './dashboard-catalog-browse.js';

export function createDashboardRequest(csrf, errorText, notify) {
  async function request(url, options = {}, asBlob = false) {
    const response = await fetch(url, {
      ...options,
      headers: {
        Accept: 'application/json',
        'X-Vosu-CSRF': csrf,
        ...(options.body ? { 'Content-Type': 'application/json' } : {}),
        ...(options.headers ?? {}),
      },
    });
    if (response.ok && asBlob) return response.blob();
    const text = await response.text();
    let payload = {};
    if (text) {
      try {
        payload = JSON.parse(text);
      } catch (_error) {
        throw new Error(`Unexpected response from vosu (${response.status})`);
      }
    }
    if (response.status === 403 && payload.error === 'csrf_token_stale') {
      const message = 'vosu restarted since this page loaded. Reload the page to continue.';
      notify(message, 'error', 0, {
        label: 'Reload', run: () => window.location.reload(), sticky: true,
      });
      throw new Error(message);
    }
    if (!response.ok || (payload.error !== undefined && payload.error !== null)) {
      const failure = new Error(errorText(payload.error ?? response.statusText));
      failure.status = response.status;
      if (payload.code !== undefined) failure.code = payload.code;
      if (payload.detail !== undefined) failure.detail = payload.detail;
      throw failure;
    }
    return payload;
  }
  return {
    requestJson: (url, options) => request(url, options),
    requestBlob: (url, options) => request(url, options, true),
  };
}

export function node(tag, text, className) {
  const element = document.createElement(tag);
  if (text !== undefined && text !== null) element.textContent = String(text);
  if (className) element.className = className;
  return element;
}
export function button(label, run, { className = 'button', disabled = false, describe } = {}) {
  const element = node('button', label, className); element.type = 'button'; element.disabled = disabled;
  if (describe) element.setAttribute('aria-label', describe);
  element.addEventListener('click', run); return element;
}

export function mountPackageImport({
  actions, endpoint, requestJson, notify, errorText, setBusy, confirmAction, onImported,
}) {
  const input = node('input');
  input.type = 'file';
  input.accept = '.zip,application/zip';
  input.hidden = true;
  const pick = button('Import .zip', () => input.click(), { describe: 'Import .zip' });
  const progress = node('progress');
  progress.hidden = true;
  progress.setAttribute('aria-label', 'Importing ZIP');
  const hint = node('span', 'Drop a ZIP to import');
  hint.hidden = true;
  actions.append(pick, input, progress, hint);
  let importing = false;

  async function importFile(file) {
    if (importing) return;
    if (!file || !/\.zip$/i.test(file.name)) {
      notify('Choose one .zip file to import.', 'error', 5000);
      return;
    }
    importing = true;
    const query = new URLSearchParams({ filename: file.name });
    const upload = () => requestJson(`${endpoint}?${query}`, {
      method: 'POST',
      body: file,
      headers: { 'Content-Type': 'application/zip' },
    });
    const showProgress = (working) => {
      progress.hidden = !working;
      setBusy(pick, working, 'Importing…');
      pick.disabled = importing;
    };
    showProgress(true);
    try {
      let item;
      try {
        item = await upload();
      } catch (error) {
        if (error.code !== 'package_exists') throw error;
        showProgress(false);
        if (!await confirmAction('Replace local package?', `${errorText(error)}. Replace its files with ${file.name}?`, 'Replace', { danger: true })) return;
        query.set('replace', 'true');
        showProgress(true);
        item = await upload();
      }
      await onImported();
      if (item.errors?.length) {
        notify(`Imported ${item.id}, but could not activate it: ${item.errors.join('; ')}`, 'error', 0);
      } else {
        notify(`Imported ${item.id}.`, 'success');
      }
    } catch (error) {
      notify(`Could not import ${file.name}: ${errorText(error)}`, 'error', 0);
    } finally {
      importing = false;
      showProgress(false);
    }
  }

  input.addEventListener('change', () => {
    const file = input.files[0];
    input.value = '';
    if (file) importFile(file);
  });
  // Cover the full page, including when an overlay card is being reordered.
  // Only OS file drops are ours; internal drag interactions stay untouched.
  const hasFiles = (event) => event.dataTransfer?.types.includes('Files');
  window.addEventListener('dragover', (event) => {
    if (!hasFiles(event)) return;
    event.preventDefault();
    event.dataTransfer.dropEffect = importing ? 'none' : 'copy';
    hint.hidden = importing;
  });
  window.addEventListener('dragleave', (event) => {
    if (!event.relatedTarget) hint.hidden = true;
  });
  window.addEventListener('drop', (event) => {
    if (!hasFiles(event)) return;
    event.preventDefault();
    hint.hidden = true;
    const { files } = event.dataTransfer;
    importFile(files.length === 1 ? files[0] : null);
  });
}
function httpUrl(value) {
  try {
    const url = new URL(String(value));
    return url.protocol === 'http:' || url.protocol === 'https:' ? url.href : null;
  } catch (_error) { return null; }
}
export function image(source, onError) {
  // Eager: a lazy image that failed later would drop its banner mid-scroll.
  const element = document.createElement('img');
  element.alt = ''; element.decoding = 'async'; element.referrerPolicy = 'no-referrer';
  element.addEventListener('error', onError, { once: true });
  element.src = source;
  return element;
}
// Catalog art (`icon_url`, `banner_url`, `preview`) loads through vosu: release
// downloads often arrive as application/octet-stream, which browsers will not
// render as SVG. vosu fetches only URLs the current validated catalog lists,
// exactly as written there, and serves them with an image type.
export function catalogArt(value) {
  return httpUrl(value) ? `/api/catalog/art?url=${encodeURIComponent(String(value))}` : null;
}
// The proxied path or an absolute http(s) URL (an installed tool's own art).
function artSource(value) {
  return typeof value === 'string' && value.startsWith('/api/catalog/art?') ? value : httpUrl(value);
}
// Card art shared by tool and catalog cards (manifest `icon`/`banner`, catalog
// `icon_url`/`banner_url`). A missing or broken icon falls back to the
// initials tile; a missing or broken banner leaves the card without one.
export function cardIcon(name, url) {
  const frame = node('div', undefined, 'tool-card__icon'); frame.setAttribute('aria-hidden', 'true');
  const initials = () => frame.replaceChildren(String(name || '?').trim().slice(0, 2));
  const source = artSource(url);
  if (source) frame.append(image(source, initials)); else initials();
  return frame;
}
export function cardBanner(url) {
  const source = artSource(url);
  if (!source) return null;
  const frame = node('div', undefined, 'tool-card__banner'); frame.setAttribute('aria-hidden', 'true');
  frame.append(image(source, () => frame.remove()));
  return frame;
}

// A source string is its exact identity; one path segment, encoded once.
export function sourcePath(source, action) {
  return `/api/catalog/sources/${encodeURIComponent(source)}/${action}`;
}

// "Couldn't fetch N catalog sources · Retry", with each source's fixed,
// redacted reason in a disclosure instead of one long run-on line.
export function sourceFailures(sources, retry) {
  const failed = sources.filter((source) => source.status === 'failed');
  if (!failed.length) return null;
  const box = node('div', undefined, 'catalog-failures');
  box.setAttribute('role', 'status');
  const line = node('p', `Couldn't fetch ${failed.length} catalog ${failed.length === 1 ? 'source' : 'sources'}.`);
  if (retry) line.append(' ', button('Retry', retry, { className: 'link-button' }));
  const details = node('details');
  details.append(node('summary', 'Details'));
  const list = node('ul');
  for (const source of failed) {
    const item = node('li');
    item.append(node('code', source.source), `: ${source.message}`);
    list.append(item);
  }
  details.append(list);
  box.append(line, details);
  return box;
}

// The A6b.7 notice on every page: revoked in-process code and removed
// plugins keep running until vosu restarts; a stopped or failed catalog
// store is named too. Hidden while there is nothing to say.
export function mountCatalogStatus({ requestJson }) {
  const banner = node('div', undefined, 'catalog-restart');
  banner.id = 'catalog-restart';
  banner.setAttribute('role', 'status');
  banner.hidden = true;
  document.querySelector('#update-notice')?.after(banner);
  async function load() {
    let status;
    try { status = await requestJson('/api/catalog/status'); } catch (_error) { return; }
    const pending = [...new Set([...(status.pending_restart ?? []), ...(status.restart_required ?? [])])];
    const disabled = status.disabled ?? [];
    banner.replaceChildren();
    if (pending.length) {
      const line = node('p');
      line.append(node('strong', 'Restart vosu to finish: '),
        `${pending.join(', ')} ${pending.length === 1 ? 'is' : 'are'} still running in the vosu process. `
        + 'Native code cannot be unloaded safely, so its removal or revoked trust applies after a restart.');
      banner.append(line);
    }
    for (const reason of disabled) banner.append(node('p', `Catalog unavailable: ${reason}. Nothing was changed on disk.`));
    banner.hidden = !banner.childElementCount;
  }
  window.addEventListener('vosu:catalog-changed', load);
  load();
}

const ATTENTION_STATES = new Set(['approval_required', 'failed', 'backoff', 'refused']);

// Global plugin attention indicator on the 04 Plugins tab and a subtle banner
// linking to /plugins whenever any plugin needs approval, failed, is backing
// off, or was refused. Clears cleanly when zero plugins need attention.
export function mountPluginAttention({ requestJson }) {
  const navLink = document.querySelector('.nav-link[data-page="plugins"]');
  let badge = navLink?.querySelector('[data-attention="plugins"]') ?? null;
  if (navLink && !badge) {
    badge = node('span', '', 'nav-attention');
    badge.dataset.attention = 'plugins';
    badge.hidden = true;
    navLink.append(badge);
  }
  const banner = node('div', undefined, 'plugin-attention');
  banner.id = 'plugin-attention';
  banner.setAttribute('role', 'status');
  banner.hidden = true;
  document.querySelector('#update-notice')?.after(banner);

  let lastSignature = '';
  async function load() {
    const [pluginsResult, statusResult] = await Promise.allSettled([
      requestJson('/api/plugins'),
      requestJson('/api/catalog/status'),
    ]);
    if (pluginsResult.status !== 'fulfilled' && statusResult.status !== 'fulfilled') return;
    const live = new Map();
    if (pluginsResult.status === 'fulfilled' && Array.isArray(pluginsResult.value?.plugins)) {
      pluginsResult.value.plugins.forEach((plugin, idx) => {
        if (!plugin) return;
        const key = plugin?.id ? `plugin:${plugin.id}` : `plugin-unnamed:${idx}`;
        live.set(key, plugin);
      });
    }
    const items = [];
    for (const [key, plugin] of live) {
      const state = plugin.runtime_state ?? plugin.state;
      if (ATTENTION_STATES.has(state)) {
        items.push({ id: key, name: plugin.name || plugin.id || key, state });
      }
    }
    if (statusResult.status === 'fulfilled' && Array.isArray(statusResult.value?.load_reports)) {
      for (const report of statusResult.value.load_reports) {
        if (report?.kind !== 'plugin' || !report.id || live.has(`plugin:${report.id}`)) continue;
        if (ATTENTION_STATES.has(report.status)) {
          items.push({ id: `plugin:${report.id}`, name: report.name || report.id, state: report.status });
        }
      }
    }
    const signature = JSON.stringify(items);
    if (signature === lastSignature) return;
    lastSignature = signature;
    if (!items.length) {
      if (badge) {
        badge.hidden = true;
        badge.textContent = '';
        badge.removeAttribute('aria-label');
        badge.removeAttribute('title');
      }
      delete navLink?.dataset.attention;
      banner.hidden = true;
      banner.replaceChildren();
      return;
    }
    const count = items.length;
    const label = `${count} ${count === 1 ? 'plugin needs' : 'plugins need'} attention`;
    if (badge) {
      badge.textContent = String(count);
      badge.hidden = false;
      badge.setAttribute('aria-label', label);
      badge.title = label;
    }
    if (navLink) navLink.dataset.attention = 'true';
    const approvals = items.filter((item) => item.state === 'approval_required').length;
    const issues = count - approvals;
    const detail = approvals && issues
      ? `${approvals} waiting for approval, ${issues} ${issues === 1 ? 'needs' : 'need'} review.`
      : approvals
        ? `${approvals} ${approvals === 1 ? 'plugin is' : 'plugins are'} waiting for approval before running.`
        : `${count} ${count === 1 ? 'plugin is' : 'plugins are'} halted or failed.`;
    const line = node('p');
    line.append(node('strong', 'Plugins need attention: '), `${detail} `);
    const link = node('a', 'Review in Plugins', 'plugin-attention__link');
    link.href = '/plugins';
    line.append(link);
    banner.replaceChildren(line);
    banner.hidden = false;
  }

  window.addEventListener('vosu:catalog-changed', load);
  window.addEventListener('vosu:plugins-changed', load);
  document.addEventListener('visibilitychange', () => { if (!document.hidden) load(); });
  load();
}
