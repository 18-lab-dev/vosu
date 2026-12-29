// The attention strip (docs/architecture/dashboard-ux.md): one region under
// the header that collects everything that needs the user (plugins needing
// approval or failing, tools needing trust or an update, the memory-reading
// permission, a quarantined update, a pending restart, an unfinished
// import, 1.x migration) as one compact line each. Each owner module
// keeps building and updating its own row element and hands it to
// `attentionRow`; the strip only orders the rows, counts the visible ones and
// hides itself when there is nothing to say.

const ORDER = ['plugin-attention', 'tool-attention', 'capability-warning', 'updater-warning', 'catalog-restart', 'import-warning', 'migration-summary'];
const COLLAPSED_KEY = 'vosu.attention-collapsed.v1';

let strip = null;

function session(key, value) {
  try {
    if (value === undefined) return window.sessionStorage.getItem(key);
    window.sessionStorage.setItem(key, value);
  } catch (_error) {
    // Without session storage the strip simply starts expanded.
  }
  return null;
}

function mount() {
  if (strip) return strip;
  const section = document.createElement('section');
  section.id = 'attention';
  section.className = 'attention';
  section.setAttribute('aria-labelledby', 'attention-title');
  section.hidden = true;
  const head = document.createElement('div');
  head.className = 'attention__head';
  const title = document.createElement('h2');
  title.id = 'attention-title';
  title.className = 'attention__title';
  const label = document.createElement('span');
  label.textContent = 'Needs attention';
  const count = document.createElement('span');
  count.className = 'attention__count';
  title.append(label, count);
  const toggle = document.createElement('button');
  toggle.type = 'button';
  toggle.className = 'link-button attention__toggle';
  toggle.dataset.attentionToggle = '';
  toggle.setAttribute('aria-controls', 'attention-rows');
  const rows = document.createElement('div');
  rows.id = 'attention-rows';
  rows.className = 'attention__rows';
  head.append(title, toggle);
  section.append(head, rows);
  (document.querySelector('#update-notice') ?? document.querySelector('.site-header'))?.after(section);

  function setExpanded(expanded) {
    rows.hidden = !expanded;
    toggle.setAttribute('aria-expanded', String(expanded));
    toggle.textContent = expanded ? 'Hide' : 'Show';
    section.dataset.collapsed = String(!expanded);
  }
  toggle.addEventListener('click', () => {
    const expanded = rows.hidden;
    session(COLLAPSED_KEY, expanded ? '' : '1');
    setExpanded(expanded);
  });
  setExpanded(session(COLLAPSED_KEY) !== '1');

  // Each row is one line that truncates; its message keeps the full text as
  // a tooltip.
  function recount() {
    const visible = [...rows.children].filter((row) => !row.hidden).length;
    const text = String(visible);
    if (count.textContent !== text) count.textContent = text;
    section.hidden = visible === 0;
    for (const message of rows.querySelectorAll(':scope > .attention-row > p')) {
      if (message.title !== message.textContent) message.title = message.textContent;
    }
  }
  // Rows show and hide themselves, so watch their `hidden` too.
  new MutationObserver(recount).observe(rows, { childList: true, subtree: true, attributes: true, attributeFilter: ['hidden'] });
  strip = { rows, recount };
  return strip;
}

// Adds `row` (an element with one of the ORDER ids) to the strip, in order.
export function attentionRow(row) {
  const { rows, recount } = mount();
  row.classList.add('attention-row');
  const rank = ORDER.indexOf(row.id);
  const next = [...rows.children].find((other) => ORDER.indexOf(other.id) > rank);
  rows.insertBefore(row, next ?? null);
  recount();
  return row;
}

// The plugin and tool rows: "Plugins need attention: … Review in Plugins".
// On the page they point at, the link applies that page's Needs attention
// filter instead of reloading the page.
export function attentionLink(href, label) {
  const link = document.createElement('a');
  link.className = 'attention-row__link';
  link.href = href;
  link.textContent = window.location.pathname === href ? 'Show them' : label;
  link.addEventListener('click', (event) => {
    if (window.location.pathname !== href) return;
    event.preventDefault();
    window.dispatchEvent(new CustomEvent('vosu:show-attention'));
  });
  return link;
}

function node(tag, text, className) {
  const element = document.createElement(tag);
  if (text !== undefined && text !== null) element.textContent = String(text);
  if (className) element.className = className;
  return element;
}

function statusRow(id) {
  const row = node('div', undefined, id);
  row.id = id;
  row.setAttribute('role', 'status');
  row.hidden = true;
  return attentionRow(row);
}

// The count beside a nav tab ("04 Plugins 27 [3]").
function navBadge(page) {
  const link = document.querySelector(`.nav-link[data-page="${page}"]`);
  let badge = link?.querySelector(`[data-attention="${page}"]`) ?? null;
  if (link && !badge) {
    badge = node('span', '', 'nav-attention');
    badge.dataset.attention = page;
    badge.hidden = true;
    link.append(badge);
  }
  return (count, label) => {
    if (!badge) return;
    badge.hidden = count === 0;
    badge.textContent = count ? String(count) : '';
    if (count) {
      badge.setAttribute('aria-label', label);
      badge.title = label;
      link.dataset.attention = 'true';
    } else {
      badge.removeAttribute('aria-label');
      badge.removeAttribute('title');
      delete link.dataset.attention;
    }
  };
}

// A6b.7: revoked in-process code and removed plugins keep running until vosu
// restarts; a stopped or failed catalog store is named too.
export function mountCatalogStatus({ requestJson }) {
  const row = statusRow('catalog-restart');
  async function load() {
    let status;
    try { status = await requestJson('/api/catalog/status'); } catch (_error) { return; }
    const pending = [...new Set([...(status.pending_restart ?? []), ...(status.restart_required ?? [])])];
    const disabled = status.disabled ?? [];
    row.replaceChildren();
    if (pending.length) {
      const line = node('p');
      line.append(node('strong', 'Restart vosu to finish: '),
        `${pending.join(', ')} ${pending.length === 1 ? 'is' : 'are'} still running in the vosu process. `
        + 'Native code cannot be unloaded safely, so its removal or revoked trust applies after a restart.');
      row.append(line);
    }
    for (const reason of disabled) row.append(node('p', `Catalog unavailable: ${reason}. Nothing was changed on disk.`));
    row.hidden = !row.childElementCount;
  }
  window.addEventListener('vosu:catalog-changed', load);
  load();
}

const PLUGIN_ATTENTION = new Set(['approval_required', 'failed', 'backoff', 'refused']);

// Which plugins need the user: a live roster entry (unnamed local plugins
// are keyed by position so each one counts) or, for a catalog plugin the
// roster lacks, its load report.
export function pluginsNeedingAttention(plugins, loadReports) {
  const live = new Map();
  (Array.isArray(plugins) ? plugins : []).forEach((plugin, index) => {
    if (plugin) live.set(plugin.id ? `plugin:${plugin.id}` : `plugin-unnamed:${index}`, plugin);
  });
  const items = [];
  for (const [key, plugin] of live) {
    const state = plugin.runtime_state ?? plugin.state;
    if (PLUGIN_ATTENTION.has(state)) items.push({ id: key, name: plugin.name || plugin.id || key, state });
  }
  for (const report of Array.isArray(loadReports) ? loadReports : []) {
    if (report?.kind !== 'plugin' || !report.id || live.has(`plugin:${report.id}`)) continue;
    if (PLUGIN_ATTENTION.has(report.status)) items.push({ id: `plugin:${report.id}`, name: report.name || report.id, state: report.status });
  }
  return items;
}

// "Plugins need attention: 2 waiting for approval, 1 needs review." and the
// count on the Plugins tab. Cleared when every plugin is healthy.
export function mountPluginAttention({ requestJson }) {
  const badge = navBadge('plugins');
  const row = statusRow('plugin-attention');
  let lastSignature = '';
  async function load() {
    const [plugins, status] = await Promise.allSettled([requestJson('/api/plugins'), requestJson('/api/catalog/status')]);
    if (plugins.status !== 'fulfilled' && status.status !== 'fulfilled') return;
    const items = pluginsNeedingAttention(plugins.value?.plugins, status.value?.load_reports);
    const signature = JSON.stringify(items);
    if (signature === lastSignature) return;
    lastSignature = signature;
    const count = items.length;
    const label = `${count} ${count === 1 ? 'plugin needs' : 'plugins need'} attention`;
    badge(count, label);
    if (!count) {
      row.hidden = true;
      row.replaceChildren();
      return;
    }
    const approvals = items.filter((item) => item.state === 'approval_required').length;
    const issues = count - approvals;
    const detail = approvals && issues
      ? `${approvals} waiting for approval, ${issues} ${issues === 1 ? 'needs' : 'need'} review.`
      : approvals
        ? `${approvals} ${approvals === 1 ? 'plugin is' : 'plugins are'} waiting for approval before running.`
        : `${count} ${count === 1 ? 'plugin is' : 'plugins are'} halted or failed.`;
    const line = node('p');
    line.append(node('strong', 'Plugins need attention: '), `${detail} `);
    row.replaceChildren(line, attentionLink('/plugins', 'Review in Plugins'));
    row.hidden = false;
  }
  window.addEventListener('vosu:catalog-changed', load);
  window.addEventListener('vosu:plugins-changed', load);
  document.addEventListener('visibilitychange', () => { if (!document.hidden) load(); });
  load();
}

// The states of a tool's backend that wait for the user.
const BACKEND_ATTENTION = { approval_required: 'approval', data_owner: 'data', failed: 'stopped', backoff: 'stopped' };

// What a tool needs from the user, from one ToolView: an invalid package, a
// decision about its native code or its stored data, a trust decision, or an
// update. A 1.x package is the migration row's job.
export function toolAttention(view) {
  if (view.status === 'invalid' && view.status_detail !== 'needs-2.0-update') return 'invalid';
  const backend = view.status !== 'disabled' && BACKEND_ATTENTION[view.backend?.state];
  if (backend) return backend;
  if (view.status !== 'disabled' && view.backend?.reason === 'migration_failed') return 'migration';
  if (view.status === 'untrusted' && !view.fixture && !view.backend) return 'untrusted';
  if (view.update_available === true) return 'update';
  return null;
}

// "Tools need attention: 1 invalid, 4 waiting for trust." On Tools the page
// reports its own list (`vosu:tools-changed`); elsewhere one read keeps the
// tab count and the row honest. A vosu without the tool host answers 404,
// which leaves both empty.
export function mountToolAttention({ requestJson, setCount }) {
  const badge = navBadge('tools');
  const row = statusRow('tool-attention');
  let lastSignature = '';
  function render(tools) {
    const reasons = { invalid: 0, stopped: 0, approval: 0, data: 0, migration: 0, untrusted: 0, update: 0 };
    for (const view of tools) {
      const reason = toolAttention(view);
      if (reason) reasons[reason] += 1;
    }
    const signature = JSON.stringify(reasons);
    if (signature === lastSignature) return;
    lastSignature = signature;
    const count = Object.values(reasons).reduce((sum, value) => sum + value, 0);
    badge(count, `${count} ${count === 1 ? 'tool needs' : 'tools need'} attention`);
    if (!count) {
      row.hidden = true;
      row.replaceChildren();
      return;
    }
    const parts = [
      reasons.invalid ? `${reasons.invalid} invalid` : null,
      reasons.stopped ? `${reasons.stopped} stopped or crashed` : null,
      reasons.approval ? `${reasons.approval} waiting for approval` : null,
      reasons.data ? `${reasons.data} waiting for a decision about stored data` : null,
      reasons.migration ? `${reasons.migration} without ${reasons.migration === 1 ? 'its' : 'their'} data from version 1` : null,
      reasons.untrusted ? `${reasons.untrusted} waiting for trust` : null,
      reasons.update ? `${reasons.update} ${reasons.update === 1 ? 'update' : 'updates'} available` : null,
    ].filter(Boolean);
    const line = node('p');
    line.append(node('strong', 'Tools need attention: '), `${parts.join(', ')}. `);
    row.replaceChildren(line, attentionLink('/tools', 'Review in Tools'));
    row.hidden = false;
  }
  window.addEventListener('vosu:tools-changed', (event) => render(event.detail ?? []));
  async function load() {
    if (window.location.pathname === '/tools') return;
    try {
      const { tools } = await requestJson('/api/tools');
      if (!Array.isArray(tools)) return;
      setCount(tools.length);
      render(tools);
    } catch (_error) {
      // Informational; the Tools page reports real failures.
    }
  }
  window.addEventListener('vosu:catalog-changed', load);
  load();
}
