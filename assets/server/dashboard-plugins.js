// Plugins page: every plugin vosu loads, kept apart from web tools on /tools.
// Renders `GET /api/plugins` (bundled and `--plugin` packages) and drives the
// approval, restart and stop routes of docs/v2/catalog-v2.md
// "Process-plugin approval and management" (A5.5); lists catalog-installed
// plugins from `/api/catalog/installed` with their source trust, runtime,
// approval and load outcome, and the A6b.7 "revocation pending restart" state;
// opens each plugin's settings (`/api/plugins/<id>/settings`, A7.1); and
// mounts the catalog plugin browser and game-support offers below it.
//
// The approval prompt is not an installer: it shows what will run (id,
// where it came from, runtime, both digests, the capabilities it provides
// and asks for, the install-path disclosure) and that it runs with the
// user's own OS rights. Cancelling leaves the plugin unloaded. Restart and
// stop name the generation this view showed, so a stale button never acts
// on a newer generation. vosu never restarts itself or a plugin to finish a
// revocation: the row says a restart of vosu is needed and leaves it there.
import { LINUX_USER_NAMESPACES, promote, uninstallFlow } from './dashboard-catalog-flow.js';
import { mountCatalogBrowser } from './dashboard-catalog-browse.js';
import { copyText, flashCopied } from './dashboard-pages.js';
import { arrange, byName, createListToolbar, dependencySections, dependencySummary, el, focusPackage, openDrawer, rowMenu, syncRows, tokensOf } from './dashboard-list.js';

const POLL_MS = 3000;

const STATES = {
  approval_required: { label: 'Needs approval', dot: 'warn' },
  starting: { label: 'Starting', dot: 'busy' },
  running: { label: 'Running', dot: 'ok' },
  backoff: { label: 'Restarting', dot: 'warn' },
  failed: { label: 'Failed', dot: 'error' },
  stopped: { label: 'Stopped', dot: 'idle' },
  stopping: { label: 'Stopping', dot: 'busy' },
  unavailable: { label: 'Runtime status unavailable', dot: 'warn' },
  inactive: { label: 'Inactive', dot: 'idle' },
};

const TRUST = { bundled: 'Bundled', development: 'Developer build', user: 'User trust' };
const RUNTIME = { process: 'Separate process', 'in-process': 'Inside vosu' };

// A catalog plugin's load outcome (`/api/catalog/status` `load_reports`).
const LOADS = {
  loaded: { label: 'Running', dot: 'ok' },
  approval_required: STATES.approval_required,
  refused: { label: 'Not loaded', dot: 'warn' },
  failed: { label: 'Load failed', dot: 'error' },
};

// Row states that need the user: they sort first and fill the Needs
// attention chip (the attention strip counts the same live states).
const ATTENTION = new Set(['approval_required', 'failed', 'backoff', 'refused', 'pending_restart', 'unavailable']);

// A6b.7: shown for a catalog plugin whose in-process code lost its trust or
// approval while running. The code is still loaded; only a restart of vosu
// unloads it, and vosu does not restart on its own.
export const PENDING_RESTART_TEXT = 'Its trust was revoked, but its code is still loaded and running inside vosu. '
  + 'Native code cannot be unloaded safely: it stops only when you restart vosu. vosu does not restart for you.';

// What each `reason` means to a person (plugin-abi.md §7.6 stages and loss
// reasons); anything else is shown as its code.
const REASONS = {
  approval: 'it has not been approved',
  load: 'its package could not be read',
  create: 'it failed to start',
  crash: 'it crashed while starting',
  timeout: 'it did not finish starting in time',
  security: 'its security setup failed',
  library: 'its library could not be loaded',
  abi: 'it was built for another plugin interface',
  generation: 'vosu was updated; restart vosu',
  exited: 'it exited unexpectedly',
  protocol_violation: 'it broke the plugin protocol',
  pressure_timeout: 'it stopped responding',
  transport_timeout: 'it lost contact with vosu',
  action_grace_expired: 'it ignored a cancelled action',
  refused: 'vosu refused to start it',
  dashboard_disabled: 'the dashboard is turned off in vosu.toml',
};

function list(values) {
  return Array.isArray(values) ? values : [];
}

function nameOf(plugin) {
  return plugin.name || plugin.id || plugin.provenance?.path || 'Unnamed plugin';
}

function shownState(plugin) {
  return plugin.runtime_state ?? plugin.state;
}

function failureDetail(plugin) {
  return plugin.runtime_failure?.message ?? (plugin.state !== 'running' ? plugin.detail : null);
}

function stateLine(plugin) {
  if (plugin.runtime_state === 'backoff') return 'An automatic runtime restart is scheduled.';
  if (plugin.runtime_state) return '';
  const reason = plugin.reason ? (REASONS[plugin.reason] ?? plugin.reason) : '';
  switch (plugin.state) {
    case 'approval_required':
      return 'It stays unloaded until you review and approve it.';
    case 'backoff': {
      const seconds = Math.max(1, Math.round((plugin.restart_delay_ms ?? 0) / 1000));
      const crashes = plugin.crash_events ?? 0;
      return `Restarting in ${seconds} s · ${crashes} crash${crashes === 1 ? '' : 'es'} in the last 5 minutes`;
    }
    case 'failed':
      return reason ? `Stopped because ${reason}.` : 'Stopped after a failure.';
    case 'stopped':
      return 'Stopped. It stays stopped until you restart it.';
    default:
      return '';
  }
}

// Insert the page's stylesheet once; it only exists on Plugins.
function ensureStyles() {
  if (document.querySelector('link[data-plugins-css]')) return;
  document.head.append(el('link', { attrs: { rel: 'stylesheet', href: '/assets/dashboard-plugins.css', 'data-plugins-css': true } }));
}

export function mountPlugins({
  root,
  results,
  requestJson,
  notify,
  setBusy,
  errorText,
  confirmAction,
  createActionDialog,
  rovingGrid = () => null,
  setCount,
  openPluginSettings,
}) {
  if (!root) return null;
  results?.removeAttribute('aria-live');
  ensureStyles();
  const state = {
    plugins: [], catalog: [], pending: new Set(), timer: 0, loaded: false, query: '', bundledOpen: false,
    // A build with local official builds lets an official plugin be replaced
    // by a local build ZIP while vosu runs.
    localOfficial: false,
    // Keyed rows (dashboard-list.js syncRows), each row's drawer content and
    // the open details drawer.
    rows: new Map(), drawers: new Map(), details: null, lastPayload: '',
  };
  let followedPackage = false;
  const status = el('p', { className: 'tools-loading', text: 'Reading plugins…', attrs: { role: 'status' } });
  const rows = el('ul', { className: 'plugin-list', attrs: { 'aria-labelledby': 'plugins-title' } });
  const bundledList = el('ul', { className: 'plugin-list' });
  const bundledSummary = el('summary');
  const bundled = el('details', { className: 'plugins-bundled' }, bundledSummary, bundledList);
  const toolbar = createListToolbar({
    page: 'plugins',
    noun: 'plugins',
    filters: [{ key: 'all', label: 'All' }, { key: 'attention', label: 'Needs attention' }, { key: 'running', label: 'Running' }, { key: 'stopped', label: 'Not running' }],
    sorts: [{ key: 'attention', label: 'Needs attention first' }, { key: 'name', label: 'Name' }],
    onChange: () => render(),
  });
  window.addEventListener('vosu:show-attention', () => toolbar.setFilter('attention'));
  const openPluginsRootBtn = el('button', {
    className: 'button',
    text: 'Open local plugins folder',
    attrs: { type: 'button', 'data-plugins-action': 'open-root', 'aria-label': 'Open local plugins folder' },
  });
  openPluginsRootBtn.addEventListener('click', async () => {
    setBusy(openPluginsRootBtn, true, 'Opening…');
    try {
      await requestJson('/api/plugins/open-root', { method: 'POST' });
      notify('Opened the local plugins folder.', 'success');
    } catch (error) {
      notify(`Could not open the local plugins folder: ${errorText(error)}`, 'error', 5000);
    } finally {
      setBusy(openPluginsRootBtn, false);
    }
  });
  // Folder actions share the page head's one row with the title and search;
  // the section keeps a one-line heading and intro (Available follows it).
  const head = document.querySelector('.page-head');
  head?.insertBefore(el('div', { className: 'page-actions', attrs: { role: 'group', 'aria-label': 'Local plugin actions' } }, openPluginsRootBtn),
    head.querySelector('.search-form'));
  const section = el('section', { className: 'plugins', attrs: { 'aria-labelledby': 'plugins-title', 'aria-busy': 'true' } },
    el('header', { className: 'tools-catalog__header tools-installed__header' },
      el('h2', { text: 'Installed plugins', attrs: { id: 'plugins-title' } }),
      el('p', { className: 'plugins__intro', text: 'Native code vosu loads. Drop a folder into the local plugins folder to load it at startup.' })),
    toolbar.element, status, rows, bundled);
  root.replaceChildren(section);
  const context = { requestJson, notify, errorText };

  function entryMatches(entry, tokens) {
    if (tokens.length === 0) return true;
    const text = [entry.name, entry.id, entry.author, entry.description, entry.source, entry.runtime, entry.kind]
      .map((value) => String(value ?? '').toLocaleLowerCase()).join(' ');
    return tokens.every((token) => text.includes(token));
  }

  const catalog = mountCatalogBrowser({
    anchor: root, kind: 'plugin', includeOffers: true, includeInstalled: false,
    requestJson, notify, errorText, setBusy, rovingGrid,
    matches: (entry, query) => entryMatches(entry, tokensOf(query)),
  });

  bundled.addEventListener('toggle', () => {
    if (tokensOf(state.query).length === 0 && toolbar.state.filter === 'all') state.bundledOpen = bundled.open;
  });

  const api = (id, action) => `/api/plugins/${encodeURIComponent(id)}/${action}`;

  // "Replace with local build…": uploads a ZIP of the owner's own build of an
  // official plugin. A process plugin is swapped while vosu runs (its old
  // version comes back if the new one does not start); an in-process one is
  // staged and runs after a restart of vosu.
  const replaceInput = el('input', { attrs: { type: 'file', accept: '.zip,application/zip', hidden: '' } });
  section.append(replaceInput);
  let replacing = null;
  replaceInput.addEventListener('change', async () => {
    const file = replaceInput.files[0];
    replaceInput.value = '';
    const target = replacing;
    replacing = null;
    if (!file || !target) return;
    if (!/\.zip$/i.test(file.name)) {
      notify('Choose one .zip file with the plugin build.', 'error', 5000);
      return;
    }
    const inProcess = target.runtime === 'in-process';
    const body = inProcess
      ? `${target.name} runs in-process and cannot be unloaded safely. vosu stages ${file.name} and runs it after you restart vosu. Its data and settings are kept.`
      : `vosu stops ${target.name}, starts ${file.name} with the same data and settings, and restores the current version if the new build does not start. You approve this exact build by replacing.`;
    if (!await confirmAction(`Replace ${target.name} with a local build?`, body, 'Replace', { danger: true })) return;
    const query = new URLSearchParams({ filename: file.name, replace: 'true', approve: 'true' });
    try {
      const item = await requestJson(`/api/plugins/import?${query}`, {
        method: 'POST', body: file, headers: { 'Content-Type': 'application/zip' },
      });
      if (item.restart_required) notify(`Staged ${item.id}. Restart vosu to run the new build.`, 'success', 0);
      else if (item.errors?.length) notify(`Replaced ${item.id}, but: ${item.errors.join('; ')}`, 'error', 0);
      else notify(`Replaced ${item.id} with ${file.name}.`, 'success');
    } catch (error) {
      notify(`Could not replace ${target.name}: ${errorText(error)}`, 'error', 0);
    } finally {
      window.dispatchEvent(new CustomEvent('vosu:catalog-changed'));
    }
  });
  function replaceItem(id, name, runtime) {
    if (!state.localOfficial || !id?.startsWith('vosu.')) return null;
    return {
      label: 'Replace with local build…', describe: `Replace ${name} with a local build`,
      attrs: { 'data-plugin-action': 'replace-local' },
      run: () => { replacing = { id, name, runtime }; replaceInput.click(); },
    };
  }
  const stagedText = (plugin) => (plugin?.restart_required
    ? `Version ${plugin.staged_version} is staged. Restart vosu to run it: in-process plugins cannot be unloaded safely.`
    : null);

  function button(label, describe, { primary = false, danger = false } = {}) {
    return el('button', {
      className: `button${primary ? ' button-primary' : ''}${danger ? ' button-danger' : ''}`,
      text: label,
      attrs: { type: 'button', 'aria-label': describe },
    });
  }

  function facts(entries) {
    return el('dl', { className: 'v-facts' }, ...entries.flatMap(([term, value]) => [el('dt', { text: term }), el('dd', {}, value)]));
  }

  function capabilityList(items) {
    const entries = list(items);
    if (!entries.length) return document.createTextNode('None');
    return el('ul', { className: 'plugin-capabilities' },
      ...entries.map((item) => el('li', {}, el('code', { text: item.id }), item.version && item.version !== '*' ? ` ${item.version}` : '')));
  }

  function review(plugin, { folderOnly = false } = {}) {
    const name = nameOf(plugin);
    const hashes = folderOnly ? plugin.folder_review : plugin.approval;
    const { dialog, body } = createActionDialog(`Approve ${name}?`);
    dialog.classList.add('plugin-approval');
    body.append(
      el('p', { className: 'plugin-approval__warning', text: `${name} runs native code in its own process with your OS account's rights: it can read and write your files and use the network. It is not sandboxed. Approve only code you trust.` }),
      facts([
        ['Plugin', el('code', { text: plugin.id })],
        ['Version', plugin.version ? `v${plugin.version}` : 'Not stated'],
        ['From', el('code', { text: plugin.provenance?.fixture
          ? `${plugin.provenance.source} (official fixture)` : plugin.provenance?.path ?? 'Unknown' })],
        ['Runtime', RUNTIME[plugin.runtime] ?? plugin.runtime],
        ['Manifest SHA-256', el('code', { className: 'plugin-digest', text: hashes.manifest_sha256 })],
        ['Library SHA-256', el('code', { className: 'plugin-digest', text: hashes.library_sha256 })],
        ['Provides', capabilityList(plugin.provides)],
        ['Requires', capabilityList(plugin.requires)],
        ['Optional', capabilityList(plugin.optional)],
      ]),
    );
    if (plugin.requires_internal_paths) {
      body.append(el('p', { className: 'plugin-approval__disclosure', text: 'It asks for osu! internal paths: it can see where osu! and its files are installed on this computer.' }));
    }
    if (plugin.linux_user_namespaces) {
      body.append(el('p', { className: 'plugin-approval__disclosure', text: LINUX_USER_NAMESPACES }));
    }
    body.append(el('p', { className: 'field-help', text: 'By default, approval covers exactly these files. If they change, vosu asks again.' }));
    const trustFolder = plugin.folder_trust !== undefined
      ? el('input', { attrs: { type: 'checkbox' } }) : null;
    if (trustFolder) {
      trustFolder.checked = plugin.folder_trust === true;
      body.append(
        el('label', {}, trustFolder, ' Trust this local folder across rebuilds'),
        el('p', { className: 'field-help', text: 'Future builds in this folder can run without another warning. Use a folder whose contents you control. A different folder, plugin ID, runtime or newly requested capability needs fresh approval.' }),
      );
    }
    const cancel = button('Cancel', `Cancel approval for ${name}`);
    const approve = button(folderOnly ? 'Trust folder' : 'Approve and start',
      folderOnly ? `Trust the local folder for ${name}` : `Approve and start ${name}`, { primary: true });
    if (folderOnly) {
      approve.disabled = true;
      trustFolder.addEventListener('change', () => { approve.disabled = !trustFolder.checked; });
    }
    body.append(el('div', { className: 'dialog-actions' }, cancel, approve));
    dialog.setAttribute('tabindex', '-1');
    dialog.focus({ preventScroll: true });
    return new Promise((resolve) => {
      let approval = null;
      cancel.addEventListener('click', () => dialog.close());
      approve.addEventListener('click', () => {
        approval = { ...hashes };
        if (trustFolder?.checked) approval.trust_folder = plugin.provenance.path;
        dialog.close();
      });
      dialog.addEventListener('close', () => resolve(approval), { once: true });
    });
  }

  async function act(control, plugin, verb, request) {
    if (state.pending.has(plugin.id)) return;
    state.pending.add(plugin.id);
    setBusy(control, true, { approve: 'Starting…', revoke: 'Revoking…', start: 'Starting…', restart: 'Restarting…', stop: 'Stopping…' }[verb]);
    try {
      const view = await requestJson(request.url, { method: request.method, ...(request.body ? { body: JSON.stringify(request.body) } : {}) });
      const state = shownState(view);
      const outcome = STATES[state]?.label ?? state;
      notify(`${nameOf(plugin)}: ${outcome}.`, ['failed', 'unavailable'].includes(state) ? 'error' : 'success');
    } catch (error) {
      notify(`Could not ${verb} ${nameOf(plugin)}: ${errorText(error)}`, 'error', 5000);
    } finally {
      state.pending.delete(plugin.id);
      setBusy(control, false);
      // A poll may have recorded the new payload while keeping this row.
      state.lastPayload = '';
      await refresh();
    }
  }

  function openPluginLogs(id, name) {
    const { dialog, body } = createActionDialog(`${name} · Logs`);
    dialog.classList.add('plugin-logs');
    dialog.dataset.pluginId = id;
    let currentLines = [];
    let requestId = 0;
    let activeController = null;
    const refreshBtn = button('Refresh', `Refresh logs for ${name}`);
    refreshBtn.dataset.pluginLogsAction = 'refresh';
    const copyBtn = button('Copy', `Copy logs for ${name}`);
    copyBtn.dataset.pluginLogsAction = 'copy';
    copyBtn.disabled = true;
    const toolbar = el('div', { className: 'plugin-logs__actions' }, refreshBtn, copyBtn);
    const notice = el('p', { className: 'field-help plugin-logs__status', text: 'Loading logs…', attrs: { role: 'status' } });
    const pre = el('pre', { className: 'plugin-logs__output', attrs: { hidden: true } });
    body.append(toolbar, notice, pre);

    dialog.addEventListener('close', () => {
      requestId += 1;
      activeController?.abort();
      activeController = null;
    }, { once: true });

    async function loadLogs({ manual = false } = {}) {
      const idForRequest = ++requestId;
      activeController?.abort();
      const controller = new AbortController();
      activeController = controller;
      if (manual) setBusy(refreshBtn, true, 'Refreshing…');
      try {
        const payload = await requestJson(api(id, 'logs'), { signal: controller.signal });
        if (idForRequest !== requestId || !dialog.open) return;
        currentLines = list(payload?.lines).map((entry) => String(entry));
        if (currentLines.length === 0) {
          pre.textContent = '';
          pre.hidden = true;
          notice.textContent = 'No stdout/stderr output captured yet.';
          notice.hidden = false;
          copyBtn.disabled = true;
        } else {
          pre.textContent = currentLines.join('\n');
          pre.hidden = false;
          pre.scrollTop = pre.scrollHeight;
          notice.textContent = '';
          notice.hidden = true;
          copyBtn.disabled = false;
        }
      } catch (error) {
        if (idForRequest !== requestId || !dialog.open || error?.name === 'AbortError') return;
        currentLines = [];
        pre.textContent = '';
        pre.hidden = true;
        notice.textContent = `Could not load logs: ${errorText(error)}`;
        notice.hidden = false;
        copyBtn.disabled = true;
      } finally {
        if (activeController === controller) activeController = null;
        if (manual && idForRequest === requestId) setBusy(refreshBtn, false);
      }
    }

    refreshBtn.addEventListener('click', () => loadLogs({ manual: true }));
    copyBtn.addEventListener('click', async () => {
      if (currentLines.length === 0) return;
      try {
        await copyText(currentLines.join('\n'));
        flashCopied(copyBtn);
        notify('Plugin logs copied.', 'success', 2600);
      } catch (error) {
        notify(`Could not copy logs: ${errorText(error)}`, 'error');
      }
    });
    loadLogs();
  }

  // The one action a plugin's state calls for, plus everything else for its
  // ⋯ menu. A healthy plugin's visible action is its Settings, when it has
  // any; Revoke and Uninstall live only in the menu.
  function actions(plugin, { catalog = false } = {}) {
    const name = nameOf(plugin);
    const result = { primary: null, items: [] };
    if (!plugin.id) return result;
    const hasSettings = catalog
      ? plugin.has_settings === true
      : (plugin.has_settings ?? (plugin.trust !== 'bundled'));
    const loaded = catalog
      ? !['approval_required', 'refused', 'failed', 'inactive'].includes(plugin.state)
      : plugin.state !== 'inactive';
    const settings = hasSettings && loaded && openPluginSettings
      ? { label: 'Settings', describe: `Settings for ${name}`, attrs: { 'data-plugin-action': 'settings' }, run: () => openPluginSettings(plugin.id, name) }
      : null;
    const verb = (key, label, request, attrs = {}) => ({
      key, label, describe: `${label} ${name}`, attrs, run: (control) => act(control, plugin, key, request),
    });
    const verbs = [];
    if (plugin.runtime !== 'process') {
      // A supervised child runtime inside an in-process plugin.
      if (plugin.runtime_state) {
        for (const [key, label] of [['start', 'Start'], ['stop', 'Stop'], ['restart', 'Restart']]) {
          if (key === 'start' && plugin.runtime_state === 'running') continue;
          verbs.push(verb(key, label, { url: api(plugin.id, `runtime/${key}`), method: 'POST' }, { 'data-plugin-action': `runtime-${key}` }));
        }
        // Stopped or failed: Start; restarting on its own: Restart now.
        const lead = { stopped: 'start', failed: 'start', backoff: 'restart' }[plugin.runtime_state];
        if (lead) result.primary = verbs.splice(verbs.findIndex((item) => item.key === lead), 1)[0];
      }
    } else {
      const generation = { generation: plugin.generation };
      const approval = (label, description, folderOnly) => ({
        label, describe: description,
        run: async (control) => {
          const body = await review(plugin, { folderOnly });
          if (body) act(control, plugin, 'approve', { url: api(plugin.id, 'approval'), method: 'POST', body });
        },
      });
      if (plugin.state === 'approval_required' && plugin.approval) {
        result.primary = approval('Review…', `Review and approve ${name}`, false);
      } else {
        if (['failed', 'stopped'].includes(plugin.state)) {
          result.primary = verb('restart', 'Start', { url: api(plugin.id, 'restart'), method: 'POST', body: generation });
        } else if (['running', 'backoff'].includes(plugin.state)) {
          verbs.push(verb('restart', 'Restart', { url: api(plugin.id, 'restart'), method: 'POST', body: generation }));
        }
        if (['running', 'backoff', 'starting'].includes(plugin.state)) {
          verbs.push(verb('stop', 'Stop', { url: api(plugin.id, 'stop'), method: 'POST', body: generation }));
        }
        if (plugin.folder_review) verbs.push(approval('Trust folder…', `Review folder trust for ${name}`, true));
      }
      verbs.push({ label: 'Logs', describe: `Logs for ${name}`, attrs: { 'data-plugin-action': 'logs' }, run: () => openPluginLogs(plugin.id, name) });
      if (plugin.approval_revocable ?? (plugin.trust === 'user' && plugin.approved)) {
        const label = plugin.folder_trust ? 'Revoke folder trust' : 'Revoke approval';
        verbs.push({ separator: true }, {
          label: `${label}…`, describe: `${label} for ${name}`, danger: true,
          run: async (control) => {
            if (!await confirmAction(`${label} for ${name}?`, `${name} runs as its own process: revoking stops it now, and it stays unloaded until you approve it again.`, 'Revoke', { danger: true })) return;
            act(control, plugin, 'revoke', { url: api(plugin.id, 'approval'), method: 'DELETE' });
          },
        });
      }
    }
    const replace = plugin.trust !== 'bundled' && replaceItem(plugin.id, name, plugin.runtime);
    if (replace) verbs.push(replace);
    if (!result.primary && settings) result.primary = settings;
    else if (settings) verbs.unshift(settings);
    result.items = verbs;
    return result;
  }

  function stateBadge(state, shown) {
    return el('span', { className: 'tool-status', attrs: { 'data-status': state } },
      el('span', { className: 'v-dot', attrs: { 'data-state': shown.dot, 'aria-hidden': 'true' } }), shown.label);
  }

  function primaryButton(action) {
    if (!action) return null;
    const control = button(action.label, action.describe, { primary: action.label !== 'Settings' });
    for (const [name, value] of Object.entries(action.attrs ?? {})) control.setAttribute(name, value);
    control.dataset.rowControl = 'primary';
    control.addEventListener('click', () => action.run(control));
    return control;
  }

  // One line: status, name, id, version and source; a one-line reason when
  // something is wrong; a dependency summary; the primary action, ⋯ and ›,
  // which opens the details drawer (runtime, trust, provenance, the full
  // state text, what the plugin requires and what uses it).
  function assemble({ key, attrs, name, rawId, version, source, facts, stateKey, shown, reason, details, plan, searchText, plugin }) {
    state.drawers.set(key, {
      name,
      content: () => [
        el('div', { className: 'plugin-details__about' }, stateBadge(stateKey, shown), ...details.filter(Boolean)),
        ...dependencySections({ dependencies: plugin?.dependencies, usedBy: plugin?.used_by }),
      ],
    });
    const open = (opener) => openDetails(key, opener);
    const expand = el('button', {
      className: 'icon-button plugin-row__expand',
      attrs: { type: 'button', 'aria-haspopup': 'dialog', 'aria-label': `Details for ${name}`, title: 'Details', 'data-row-control': 'details' },
    }, el('span', { attrs: { 'aria-hidden': 'true' }, text: '›' }));
    expand.addEventListener('click', () => open(expand));
    const menu = rowMenu(`More actions for ${name}`, plan.items);
    return el('li', { className: 'plugin-row', attrs: { ...attrs, 'data-state': stateKey, 'data-search-text': searchText.toLocaleLowerCase(), 'data-attention': String(ATTENTION.has(stateKey)) } },
      el('div', { className: 'plugin-row__main' },
        el('p', { className: 'plugin-row__title' },
          stateBadge(stateKey, shown),
          el('span', { className: 'plugin-row__name', text: name }),
          rawId ? el('code', { className: 'plugin-row__id', text: rawId }) : null,
          version ? el('span', { className: 'tool-card__version', text: `v${version}` }) : null,
          source ? el('span', { className: 'badge plugin-row__source', text: source }) : null,
          plugin?.used_by?.length && plugin.used_by.every((user) => user.kind === 'tool')
            ? el('span', { className: 'badge plugin-row__source', text: 'Serves tools' }) : null,
          // Where its code runs (and, from a catalog, how far its source is
          // trusted) is a trust signal, so it stays on the row.
          facts ? el('span', { className: 'plugin-row__facts', text: facts, attrs: { title: facts } }) : null),
        reason,
        dependencySummary({ name, dependencies: plugin?.dependencies, usedBy: plugin?.used_by, onOpen: open })),
      el('div', { className: 'plugin-row__actions' }, primaryButton(plan.primary), menu, expand));
  }

  // One drawer, refreshed by render() while it is open.
  function openDetails(key, opener) {
    const drawer = state.drawers.get(key);
    if (!drawer) return;
    state.details?.dialog.close();
    const control = opener.dataset.rowControl;
    const { dialog, body } = openDrawer({
      title: drawer.name,
      className: 'plugin-details',
      attrs: { 'data-plugin-key': key },
      content: drawer.content(),
      opener,
      restoreFocus: () => state.rows.get(key)?.node.querySelector(`[data-row-control="${CSS.escape(control)}"]`),
    });
    dialog.addEventListener('close', () => {
      if (state.details?.dialog === dialog) state.details = null;
    }, { once: true });
    state.details = { dialog, body, key, signature: state.rows.get(key)?.signature };
  }

  function row(plugin, key) {
    const stateKey = shownState(plugin);
    const shown = STATES[stateKey] ?? { label: stateKey, dot: 'idle' };
    const meta = [plugin.id, RUNTIME[plugin.runtime], TRUST[plugin.trust],
      plugin.folder_trust && plugin.approved ? 'Folder trusted across rebuilds' : null].filter(Boolean).join(' · ');
    const line = stateLine(plugin);
    const detail = failureDetail(plugin);
    const path = plugin.provenance?.path;
    // The one-line reason is only for rows that need the user. Approval's own
    // sentence beats the host's raw "approval_required" detail, which (like
    // a stopped plugin's last failure) stays in Details.
    const attention = ATTENTION.has(stateKey);
    const reasonText = (!attention ? null : stateKey === 'approval_required' ? line || detail : detail || line)
      ?? stagedText(plugin);
    return assemble({
      key,
      plugin,
      attrs: { 'data-plugin-id': plugin.id ?? '' },
      name: nameOf(plugin),
      version: plugin.version,
      source: plugin.trust === 'bundled' ? null : ({ development: 'Developer', user: 'Local' }[plugin.trust] ?? null),
      facts: RUNTIME[plugin.runtime],
      stateKey,
      shown,
      reason: reasonText ? el('p', {
        className: reasonText === detail ? 'tool-detail plugin-row__reason' : 'plugin-row__line plugin-row__reason',
        text: reasonText,
        attrs: { title: reasonText },
      }) : null,
      details: [
        meta ? el('p', { className: 'plugin-row__meta', text: meta }) : null,
        path ? el('p', { className: 'plugin-row__line' }, 'From ', el('code', { text: path })) : null,
        line && line !== reasonText ? el('p', { className: 'plugin-row__line', text: line }) : null,
        detail && detail !== reasonText ? el('p', { className: 'tool-detail', text: detail }) : null,
      ],
      plan: actions(plugin),
      searchText: [
        nameOf(plugin), plugin.id, plugin.runtime, RUNTIME[plugin.runtime],
        plugin.trust, TRUST[plugin.trust], stateKey, shown.label, plugin.reason, detail,
      ].filter(Boolean).join(' '),
    });
  }

  // A catalog-installed plugin: what core recorded at install (exact
  // source, runtime, approval presence), the source's current trust, the
  // last operation's load outcome and the A6b.7 pending-restart marker.
  function catalogRow({ record, source, load, pending }, process, key, replacedLocally = false) {
    const displayName = process?.name || record.name || record.id;
    const showRawId = displayName !== record.id;
    const runtime = process?.runtime ?? record.runtime;
    const version = process?.version || record.version;
    const processState = process && shownState(process);
    const stateKey = pending ? 'pending_restart' : (processState ?? load?.status ?? 'installed');
    const shown = pending
      ? { label: 'Revocation pending restart', dot: 'warn' }
      : (STATES[processState] ?? LOADS[load?.status] ?? { label: 'Installed', dot: 'idle' });
    const trust = record.fixture ? 'Official fixture' : record.official ? 'Official source'
      : !source ? 'Source removed'
        : source.trusted ? 'Trusted source' : 'Untrusted source';
    const approval = !process && runtime === 'process' ? (record.approved ? 'Approved' : 'Not approved') : null;
    const meta = [showRawId ? null : record.id, RUNTIME[runtime], trust, approval,
      record.installed_for === 'dependency' ? 'Dependency' : null].filter(Boolean).join(' · ');
    const plan = process ? actions(process, { catalog: true }) : { primary: null, items: [] };
    // When `/api/plugins` omits a loaded in-process catalog plugin (pre-v2
    // handoff), fall back only when `load_reports` confirms it loaded and
    // `has_settings` was not explicitly false.
    if (!process && load?.status === 'loaded' && runtime === 'in-process' && record.has_settings !== false && openPluginSettings) {
      plan.primary = { label: 'Settings', describe: `Settings for ${displayName}`, attrs: { 'data-plugin-action': 'settings' }, run: () => openPluginSettings(record.id, displayName) };
    }
    if (!process && runtime === 'process') {
      plan.items.push({ label: 'Logs', describe: `Logs for ${displayName}`, attrs: { 'data-plugin-action': 'logs' }, run: () => openPluginLogs(record.id, displayName) });
    }
    if (!plan.items.some((item) => item.attrs?.['data-plugin-action'] === 'replace-local')) {
      const replace = replaceItem(record.id, displayName, runtime);
      if (replace) plan.items.push(replace);
    }
    if (record.installed_for === 'dependency') {
      plan.items.push({ label: 'Keep', describe: `Keep ${displayName} even when nothing needs it`, run: () => promote({ target: record, name: displayName, ...context }) });
    }
    if (!plan.items.some((item) => item.separator)) plan.items.push({ separator: true });
    plan.items.push({ label: 'Uninstall…', describe: `Uninstall ${displayName}`, danger: true, run: () => uninstallFlow({ target: record, name: displayName, ...context }) });
    const detail = (process && failureDetail(process)) ?? (process?.state !== 'running' ? load?.detail : null);
    const line = process && stateLine(process);
    const staged = stagedText(process)
      ?? (replacedLocally ? 'A local build runs instead of this catalog version. Remove it from the local plugins folder and restart vosu to use this version again.' : null);
    return assemble({
      key,
      plugin: process,
      attrs: { 'data-plugin-id': record.id, 'data-catalog-plugin': record.id },
      name: displayName,
      rawId: showRawId ? record.id : null,
      version,
      source: 'Catalog',
      facts: [RUNTIME[runtime], trust].filter(Boolean).join(' · '),
      stateKey,
      shown,
      reason: pending ? el('p', { className: 'plugin-row__line plugin-row__pending plugin-row__reason', text: PENDING_RESTART_TEXT })
        : detail && ATTENTION.has(stateKey) ? el('p', { className: 'tool-detail plugin-row__reason', text: detail, attrs: { title: detail } })
          : staged ? el('p', { className: 'plugin-row__line plugin-row__pending plugin-row__reason', text: staged }) : null,
      details: [
        el('p', { className: 'plugin-row__meta', text: meta }),
        el('p', { className: 'plugin-row__line' }, 'From ', el('code', { text: record.source })),
        line ? el('p', { className: 'plugin-row__line', text: line }) : null,
        detail && !pending && !ATTENTION.has(stateKey) ? el('p', { className: 'tool-detail', text: detail }) : null,
      ],
      plan,
      searchText: [
        displayName, record.id, record.source, runtime, RUNTIME[runtime], trust, approval,
        stateKey, shown.label, process?.name, detail,
      ].filter(Boolean).join(' '),
    });
  }

  function chipOf(item) {
    const key = item.dataset.state;
    if (ATTENTION.has(key)) return 'attention';
    return ['running', 'loaded'].includes(key) ? 'running' : 'stopped';
  }

  // Search and the chip hide rows; the bundled group opens while a narrowed
  // view has a match inside it, and returns to the user's choice after.
  function applyFilter() {
    const tokens = tokensOf(state.query);
    const { filter } = toolbar.state;
    const counts = { all: 0, attention: 0, running: 0, stopped: 0 };
    const show = (item) => {
      const chip = chipOf(item);
      counts.all += 1;
      counts[chip] += 1;
      const match = tokens.every((token) => (item.dataset.searchText ?? '').includes(token))
        && (filter === 'all' || chip === filter);
      if (item.hidden === match) item.hidden = !match;
      return match;
    };
    const visibleRows = [...rows.children].filter(show).length;
    const bundledItems = [...bundledList.children];
    const visibleBundled = bundledItems.filter(show).length;
    const narrowed = tokens.length > 0 || filter !== 'all';
    if (narrowed) {
      bundled.hidden = visibleBundled === 0;
      if (visibleBundled > 0) bundled.open = true;
    } else {
      bundled.hidden = bundledItems.length === 0;
      bundled.open = state.bundledOpen;
    }
    toolbar.setCounts(counts);
    toolbar.setSummary(visibleRows + visibleBundled, counts.all);
    const showEmpty = narrowed && counts.all > 0 && visibleRows === 0 && visibleBundled === 0;
    let empty = section.querySelector(':scope > .no-results');
    if (showEmpty && !empty) {
      empty = el('div', { className: 'no-results' },
        el('h2', { text: 'No matching plugins' }),
        el('p', { text: tokens.length ? 'Try fewer words, a plugin ID, or a status such as running.' : 'Nothing in this view. Choose All to see every plugin.' }));
      section.append(empty);
    } else if (!showEmpty) {
      empty?.remove();
    }
  }

  function sorted(entries) {
    const compare = (a, b) => byName(a.name, b.name) || byName(a.key, b.key);
    if (toolbar.state.sort === 'name') return entries.sort(compare);
    return entries.sort((a, b) => Number(ATTENTION.has(b.state)) - Number(ATTENTION.has(a.state)) || compare(a, b));
  }

  // Keyed: a row is rebuilt only when its own data changed (and never while
  // an action on it is pending); the rest stay, focus and menus included.
  function render() {
    if (!state.loaded) return;
    const isCatalogView = (plugin) => plugin.provenance?.kind === 'installed' || plugin.source === 'catalog';
    const matches = new Map(state.plugins.filter(isCatalogView).map((plugin) => [plugin.id, plugin]));
    const ids = new Set(state.catalog.map(({ record }) => record.id));
    const external = state.plugins.filter((plugin) => plugin.trust !== 'bundled'
      && !(isCatalogView(plugin) && ids.has(plugin.id)));
    const localIds = new Set(external.filter((plugin) => !isCatalogView(plugin)).map((plugin) => plugin.id));
    const builtIn = state.plugins.filter((plugin) => plugin.trust === 'bundled');
    setCount?.(external.length + state.catalog.length + builtIn.length);
    const entry = (key, view, build, name) => ({ key, name, state: view ? shownState(view) : null, signature: JSON.stringify(view), render: () => build(key) });
    const installed = sorted([
      ...external.map((plugin, index) => entry(plugin.id ? `plugin:${plugin.id}` : `unnamed:${index}`, plugin, (key) => row(plugin, key), nameOf(plugin))),
      ...state.catalog.map((item) => {
        const process = matches.get(item.record.id);
        const view = { ...item, process };
        const replacedLocally = !process && localIds.has(item.record.id);
        const built = entry(`catalog:${item.record.id}`, { ...view, replacedLocally }, (key) => catalogRow(item, process, key, replacedLocally), process?.name || item.record.name || item.record.id);
        built.state = item.pending ? 'pending_restart' : (process ? shownState(process) : item.load?.status);
        return built;
      }),
    ]);
    const builtInEntries = sorted(builtIn.map((plugin) => entry(`bundled:${plugin.id}`, plugin, (key) => row(plugin, key), nameOf(plugin))));
    const nodes = syncRows(state.rows, [...installed, ...builtInEntries], {
      keep: (key) => state.pending.has(key.slice(key.indexOf(':') + 1)),
    });
    arrange(rows, nodes.slice(0, installed.length));
    arrange(bundledList, nodes.slice(installed.length));
    for (const key of state.drawers.keys()) if (!state.rows.has(key)) state.drawers.delete(key);
    const open = state.details;
    const signature = open && state.rows.get(open.key)?.signature;
    if (open && !signature) open.dialog.close();
    else if (open && signature !== open.signature) {
      open.signature = signature;
      open.body.replaceChildren(...state.drawers.get(open.key).content());
    }
    status.textContent = external.length || state.catalog.length
      ? ''
      : `${builtIn.length ? 'No additional plugins installed.' : 'No plugins installed.'} Install one from Available below, or start vosu with --plugin <folder>.`;
    const failing = builtIn.filter((plugin) => shownState(plugin) !== 'running');
    bundledSummary.textContent = `${builtIn.length} bundled plugin${builtIn.length === 1 ? '' : 's'} · ${failing.length ? `${failing.length} not running` : 'all running'}`;
    applyFilter();
    if (!followedPackage) {
      followedPackage = focusPackage(section, 'data-plugin-id');
      if (followedPackage && bundled.open) state.bundledOpen = true;
    }
  }

  async function refresh() {
    window.clearTimeout(state.timer);
    try {
      const payload = await requestJson('/api/plugins');
      const firstLoad = !state.loaded;
      state.plugins = list(payload.plugins);
      state.localOfficial = payload.local_official_builds === true;
      state.loaded = true;
      // Rows are keyed, so an unchanged poll touches nothing at all.
      const signature = JSON.stringify([state.plugins, state.catalog]);
      if (firstLoad || signature !== state.lastPayload) {
        state.lastPayload = signature;
        render();
        window.dispatchEvent(new CustomEvent('vosu:plugins-changed'));
      }
      section.removeAttribute('aria-busy');
    } catch (error) {
      if (!state.loaded) {
        status.textContent = `Couldn't read plugins: ${errorText(error)}`;
        section.removeAttribute('aria-busy');
      }
    } finally {
      if (!document.hidden) state.timer = window.setTimeout(refresh, POLL_MS);
    }
  }

  // Catalog records change only through catalog operations, which announce
  // themselves with `vosu:catalog-changed`; no polling.
  async function refreshCatalog() {
    try {
      const [installed, catalogStatus, sources] = await Promise.all([
        requestJson('/api/catalog/installed'),
        requestJson('/api/catalog/status'),
        requestJson('/api/catalog/sources'),
      ]);
      const bySource = new Map(list(sources.sources).map((source) => [source.source, source]));
      const pending = new Set(list(catalogStatus.pending_restart));
      const loads = new Map(list(catalogStatus.load_reports)
        .filter((report) => report.kind === 'plugin').map((report) => [report.id, report]));
      state.catalog = list(installed.packages).filter((record) => record.kind === 'plugin').map((record) => ({
        record, source: bySource.get(record.source) ?? null, load: loads.get(record.id) ?? null, pending: pending.has(record.id),
      }));
    } catch (_error) {
      // A disabled catalog is named by the page's catalog status notice.
      state.catalog = [];
    }
    state.lastPayload = JSON.stringify([state.plugins, state.catalog]);
    if (state.loaded) render();
  }

  window.addEventListener('vosu:catalog-changed', () => { refreshCatalog(); refresh(); });
  document.addEventListener('visibilitychange', () => {
    if (!document.hidden) refresh();
  });
  refreshCatalog();
  refresh();

  return (query) => {
    state.query = query;
    applyFilter();
    catalog.filter(query);
  };
}
