// A stateful stand-in for the routes of docs/v2/tool-backends.md "Dashboard
// API", for tests/dashboard_tool_backend_browser.mjs. It answers like vosu,
// records every write and refuses a body that vosu would refuse.
export const SECRET = 'never-show-this-backend-secret';
export const SOURCE = 'acme/tools';
const HEX = (digit) => digit.repeat(64);
const catalog = (source = SOURCE) => ({ kind: 'catalog', source });
const local = { kind: 'local' };
const OSU = { plugin_id: 'vosu.osu', name: 'osu!', optional: false, satisfied: true, capabilities: ['field:vosu.osu.beatmap', 'action:vosu.osu.beatmap.import'] };
const LIBRARY = { plugin_id: 'vosu.tools.lazer-library', name: 'Lazer library', optional: false, satisfied: false, capabilities: ['field:vosu.tools.lazer-library'] };

export const question = {
  from: catalog('18-lab-dev/vosu-tools'),
  to: catalog(),
  paths: [{ path: '/home/me/.local/share/vosu/tool-data/data-owner', bytes: 127_400_000 }],
  settings: 3,
  secrets: true,
};

function backend(state, extra = {}) {
  const { approval, ...rest } = extra;
  return {
    state, reason: null, detail: null, generation: 4, crash_events: 0, restarts: 0, restart_delay_ms: null,
    origin: catalog(), linux_user_namespaces: false,
    requires: [{ id: 'action:vosu.osu.beatmap.import', version: '^1.0.0', satisfied: true, provider: 'vosu.osu' }],
    optional: [],
    page_actions: [{ name: 'queue.add', title: 'Queue downloads' }, { name: 'queue.clear', title: 'Clear the queue' }],
    approval: { required: true, approved: true, trusted_folder: false, folder: null, backend_sha256: HEX('a'), library_sha256: HEX('b'), ...approval },
    data_owner: null,
    ...rest,
  };
}

function tool(id, name, extra = {}) {
  return {
    id, name, version: '1.2.0', description: `${name} for your maps.`, author: 'Acme', homepage: null, icon_url: null, banner_url: null,
    source: 'user', update_available: false, trusted: true, enabled: true, status: 'blocked', status_detail: null,
    ui_url: `http://127.0.0.1:25150/tools/${id}/`,
    requires: [{ id: 'field:vosu.osu.beatmap', version: '^1.0.0', satisfied: true, provider: 'vosu.osu' }], optional: [],
    has_settings: true, dependencies: [OSU], manifest_sha256: HEX('d'), backend: null, ...extra,
  };
}

const unapproved = { approved: false };
export const MOVE_FAILED = 'vosu could not move its data from version 1: filesystem error while accessing tool-data (StorageFull). Nothing was lost. Fix that, then restart vosu to try again';

// One tool in every state a backend can have, plus two without one.
export function tools() {
  return [
    tool('ready', 'Beatmap downloader', { status: 'running', backend: backend('running') }),
    tool('recovered', 'Practice', { status: 'running', backend: backend('running', { reason: 'exited', detail: 'The process ended with signal 11', crash_events: 1, restarts: 1 }) }),
    tool('approval', 'Skin studio', {
      status: 'untrusted', trusted: false, status_detail: 'The backend needs your approval',
      requires: [], optional: [{ id: 'field:vosu.skin', version: '^1.0.0', satisfied: true, provider: 'vosu.osu' }],
      backend: backend('approval_required', {
        reason: 'approval_required', detail: 'the backend needs approval', linux_user_namespaces: true, approval: unapproved,
        requires: [{ id: 'field:vosu.osu.internal.paths', version: '^1.0.0', satisfied: true, provider: 'vosu.osu' }],
        optional: [{ id: 'field:vosu.tools.lazer-library', version: '^1.0.0', satisfied: false, provider: null }],
        page_actions: [{ name: 'skin.export', title: 'Export a skin' }, { name: 'skin.apply', title: 'Apply a skin in osu!' }],
      }),
    }),
    tool('dev-folder', 'Dev meter', {
      source: 'dev', status: 'untrusted', trusted: false,
      backend: backend('approval_required', { reason: 'approval_required', origin: local, approval: { ...unapproved, folder: '/home/me/src/dev-meter' } }),
    }),
    tool('data-owner', 'Map notes', { backend: backend('data_owner', { reason: 'data_owner', data_owner: question }) }),
    tool('starting', 'Replay renderer', { backend: backend('starting', { approval: { backend_sha256: null, library_sha256: null } }) }),
    tool('restarting', 'Score sync', { backend: backend('backoff', { reason: 'exited', detail: 'The process ended with exit code 1', crash_events: 2, restart_delay_ms: 8000 }) }),
    tool('crashed', 'Server pp', { source: 'official', backend: backend('failed', { reason: 'exited', detail: 'The process ended with signal 6', crash_events: 5, origin: catalog('18-lab-dev/vosu-tools'), approval: { required: false, approved: false } }) }),
    tool('slow', 'Slow starter', { backend: backend('failed', { reason: 'timeout', detail: 'Not ready after 10 s' }) }),
    tool('changed', 'Collection manager', { backend: backend('failed', { reason: 'backend_changed', detail: 'lib/libcollections.so differs from the installed file' }) }),
    tool('changed-local', 'My meter', { backend: backend('failed', { reason: 'backend_changed', origin: local }) }),
    tool('unreadable', 'Old mirror', { backend: backend('failed', { reason: 'backend_unverified', detail: 'lib/data is a link' }) }),
    tool('waiting', 'Lazer browser', { status_detail: 'Waiting for Lazer library', dependencies: [OSU, LIBRARY], backend: backend('waiting', { reason: 'requirement' }) }),
    tool('moving', 'Replay queue', { backend: backend('waiting', { reason: 'migrating', detail: 'vosu is moving its data from version 1' }) }),
    tool('not-moved', 'Practice maps', { status_detail: MOVE_FAILED, backend: backend('waiting', { reason: 'migration_failed', detail: MOVE_FAILED }) }),
    tool('replacing', 'Map feed', { backend: backend('stopped') }),
    tool('disabled', 'Chat log', { status: 'disabled', enabled: false, backend: backend('stopped') }),
    tool('disabled-unapproved', 'Chat bot', { status: 'untrusted', trusted: false, enabled: false, backend: backend('stopped', { approval: unapproved }) }),
    tool('local-build', 'Tablet area', { status: 'running', local_build: true, backend: backend('running', { origin: local }) }),
    tool('official', 'Map analysis', {
      status: 'running', source: 'official', backend: backend('running', { origin: catalog('18-lab-dev/vosu-tools'), approval: { required: false, approved: false } }),
      local_build_data: { ...question, to: local, from: catalog('18-lab-dev/vosu-tools'), secrets: false, paths: [{ path: '/home/me/.local/share/vosu/tool-data/official', bytes: 90_000_000 }] },
    }),
    tool('web-ready', 'Star chart', { status: 'running', source: 'official', requires: [], dependencies: [] }),
    tool('web-untrusted', 'Colour picker', { status: 'untrusted', trusted: false, dependencies: [] }),
  ];
}

const permission = (id, version = '^1.0.0', optional = false) => ({ id, version, optional });
const add = (extra) => ({
  kind: 'tool', source: SOURCE, version: '2.0.0', reason: 'requested', native: true, trust: 'user', runtime: 'process',
  needs_approval: true, requires_internal_paths: false, ...extra,
});
const review = (extra) => ({
  changed: true, permissions: [permission('action:vosu.osu.beatmap.import')],
  page_actions: [{ name: 'queue.add', title: 'Queue downloads' }], ...extra,
});

// What each catalog entry's plan answers.
export const plans = {
  'fresh-tool': (optional) => ({
    plan_id: optional.length ? 'fresh-extra' : 'fresh',
    adds: [
      ...(optional.length ? [add({ id: 'acme.library', kind: 'plugin', version: '1.0.0', reason: 'optional' })] : []),
      add({
        id: 'fresh-tool', requires_internal_paths: true, linux_user_namespaces: true, page_permissions: [permission('field:vosu.osu.beatmap'), permission('field:vosu.skin', '^1.0.0', true)],
        backend: review({ permissions: [permission('field:vosu.osu.internal.paths'), permission('field:acme.library', '^1.0.0', true)], data_owner: { ...question, to: catalog() } }),
      }),
    ],
    optional: optional.length ? [] : [{ id: 'acme.library', name: 'Acme library', description: 'Lists the maps in your collection.', source: SOURCE, version: '1.0.0', used_by: ['fresh-tool'], capabilities: ['field:acme.library'] }],
    errors: [],
  }),
  'plain-tool': () => ({
    plan_id: 'plain', errors: [],
    adds: [add({ id: 'plain-tool', version: '1.0.0', native: false, runtime: undefined, trust: undefined, needs_approval: false })],
  }),
  ready: () => ({
    plan_id: 'page-update', errors: [],
    adds: [add({
      id: 'ready', version: '1.3.0', installed_version: '1.2.0', needs_approval: false, page_permissions: [permission('field:vosu.osu.beatmap', '^2.0.0'), permission('field:vosu.play', '^1.0.0', true)],
      page_permission_changes: [
        { before: permission('field:vosu.osu.beatmap'), after: permission('field:vosu.osu.beatmap', '^2.0.0') },
        { before: null, after: permission('field:vosu.play', '^1.0.0', true) },
        { before: permission('field:vosu.skin'), after: null },
      ],
      backend: review({ changed: false }),
    })],
  }),
  recovered: () => ({
    plan_id: 'native-update', errors: [],
    adds: [add({ id: 'recovered', version: '2.0.0', installed_version: '1.2.0', page_permissions: [permission('field:vosu.osu.beatmap')], backend: review() })],
  }),
  changed: () => ({
    plan_id: 'reinstall', errors: [],
    adds: [add({ id: 'changed', version: '1.2.0', installed_version: '1.2.0', needs_approval: false, page_permissions: [permission('field:vosu.osu.beatmap')], backend: review({ changed: false }) })],
  }),
  'local-build': () => ({
    plan_id: 'catalog-version', errors: [],
    adds: [add({
      id: 'local-build', version: '1.2.0', installed_version: '1.2.0', page_permissions: [permission('field:vosu.osu.beatmap')],
      backend: review({ data_owner: { ...question, from: local, secrets: false } }),
    })],
  }),
};

const setting = (uniqueID, title, type, value, description = '') => ({ uniqueID, title, type, value, description });

export class FakeVosu {
  constructor() {
    this.tools = tools();
    this.writes = [];
    this.logs = ['[stdout] listening', '[stderr] could not reach the mirror'];
    // One-shot refusals by route suffix: `{ status, body, before }`.
    this.refuse = {};
    this.settings = {
      settings: [setting('accent', 'Accent colour', 'color', '#ff963f'), setting('compact', 'Compact list', 'checkbox', false, 'Show more maps at once.')],
      values: { compact: true },
      secrets: {},
      backend: {
        settings: [setting('mirror', 'Mirror', 'options', 'main', 'Where maps are downloaded from.'), setting('token', 'API token', 'password', ''), setting('proxy', 'Proxy password', 'password', '')],
        values: { mirror: 'main', token: '', proxy: '' },
        secrets: { token: true, proxy: false },
      },
    };
    this.settings.backend.settings[0].options = ['main', 'backup'];
    this.leftovers = [{
      kind: 'tool', id: 'old-notes', paths: [{ path: '/home/me/.local/share/vosu/tool-data/old-notes', bytes: 1200 }],
      settings: [
        { file: '/home/me/.config/vosu/tools/settings/old-notes.json', values: null },
        { file: '/home/me/.config/vosu/plugins/settings.json', values: 3 },
      ],
      in_use: false,
    }, {
      kind: 'tool', id: 'dev-meter', paths: [{ path: '/home/me/.local/share/vosu/tool-data/dev-meter', bytes: null }], settings: [], in_use: true,
    }];
  }

  view(id) { return this.tools.find((view) => view.id === id); }

  ready(id, extra = {}) {
    const view = this.view(id);
    Object.assign(view, { status: 'running', status_detail: null, trusted: true });
    Object.assign(view.backend, { state: 'running', reason: null, detail: null, data_owner: null, generation: view.backend.generation + 1, ...extra });
    return view;
  }

  async install(context, dashboard) {
    await context.route(`${dashboard}/api/{tools,catalog}/**`, (route) => this.answer(route, dashboard));
    await context.route(`${dashboard}/api/tools`, (route) => this.answer(route, dashboard));
  }

  async answer(route, dashboard) {
    const request = route.request();
    const url = new URL(request.url());
    const path = url.pathname;
    const method = request.method();
    const json = (body, status = 200) => route.fulfill({ status, json: body });
    const refusal = (code, status, error = code, extra = {}) => json({ code, error, ...extra }, status);
    let body = null;
    if (method !== 'GET') {
      const zip = path === '/api/tools/import';
      body = zip ? null : JSON.parse(request.postData() ?? 'null');
      this.writes.push({ method, path, query: Object.fromEntries(url.searchParams), body, csrf: request.headers()['x-vosu-csrf'] ?? '' });
      const planned = this.refuse[path];
      if (planned) {
        delete this.refuse[path];
        planned.before?.();
        return json(planned.body, planned.status);
      }
    }
    if (path === '/api/tools') return json({ tools: this.tools, local_official_builds: true });
    if (path === '/api/tools/import') return json({ id: url.searchParams.get('filename').replace(/\.zip$/, ''), errors: [] });
    const match = path.match(/^\/api\/tools\/([^/]+)(?:\/(.+))?$/);
    if (match) return this.tool(match[1], match[2] ?? '', method, body, json, refusal);
    return this.catalog(path, method, body, json, refusal, dashboard);
  }

  tool(id, action, method, body, json, refusal) {
    const view = this.view(id);
    if (!view) return refusal('unknown_tool', 404);
    const keys = Object.keys(body ?? {}).sort().join();
    const { backend: native } = view;
    switch (`${method} ${action}`) {
      case 'GET ': return json(view);
      case 'GET settings': return json(view.backend ? this.settings : { ...this.settings, backend: null });
      case 'POST settings':
      case 'POST settings/backend': return json({ result: 'success' });
      case 'POST enable': Object.assign(view, { enabled: true, status: 'running' }); native.state = 'running'; return json(view);
      case 'GET backend/logs': return json({ id, lines: this.logs });
      case 'POST backend/restart':
        if (keys !== 'generation' || body.generation !== native.generation) return refusal('generation_changed', 409);
        return json(this.ready(id));
      case 'POST backend/approval':
        if (!['backend_sha256,library_sha256,manifest_sha256', 'backend_sha256,library_sha256,manifest_sha256,trust_folder'].includes(keys)) return refusal('invalid_request', 400);
        if (body.backend_sha256 !== native.approval.backend_sha256) return refusal('approval_stale', 409);
        Object.assign(native.approval, { approved: true, trusted_folder: 'trust_folder' in body });
        return json(this.ready(id));
      case 'DELETE backend/approval':
        Object.assign(native, { state: 'approval_required', reason: 'approval_required' });
        native.approval.approved = false;
        view.status = 'blocked';
        return json(view);
      case 'POST backend/data':
        if (keys !== 'choice,from,to' || !['hand_over', 'delete'].includes(body.choice)) return refusal('invalid_request', 400);
        if (JSON.stringify(body.from) !== JSON.stringify(native.data_owner?.from)) return refusal('data_owner_changed', 409);
        return json(this.ready(id));
      default: return refusal('unknown_route', 404);
    }
  }

  catalog(path, method, body, json, refusal) {
    const installed = this.tools.filter((view) => view.backend?.origin.kind === 'catalog' || view.local_build || view.source === 'official')
      .map((view) => ({
        kind: 'tool', id: view.id, name: view.name, version: view.version, installed_for: 'request',
        source: view.source === 'official' ? '18-lab-dev/vosu-tools' : SOURCE, official: view.source === 'official',
      }));
    const entry = (id, name, version, extra = {}) => ({
      kind: 'tool', id, name, version, description: `${name} for your maps.`, author: 'Acme', source: SOURCE, official: false, source_trusted: false,
      host_supported: true, target_supported: true, backend: true, runtime: 'process', installed: null, ...extra,
    });
    switch (path) {
      case '/api/catalog/installed': return json({ packages: installed });
      case '/api/catalog/sources': return json({ sources: [{ source: SOURCE, enabled: true, official: false, trusted: false, status: 'ok', entries: 4 }] });
      case '/api/catalog/entries': return json({
        fetched: true,
        entries: [
          entry('fresh-tool', 'Fresh tool', '2.0.0'),
          entry('plain-tool', 'Plain tool', '1.0.0', { backend: undefined, runtime: null }),
          entry('ready', 'Beatmap downloader', '1.3.0', { installed: { source: SOURCE, version: '1.2.0' } }),
          entry('recovered', 'Practice', '2.0.0', { installed: { source: SOURCE, version: '1.2.0' } }),
        ],
      });
      case '/api/catalog/status': return json({ load_reports: [{ kind: 'tool', id: 'plain-tool', status: 'loaded' }], pending_restart: [], disabled: [] });
      case '/api/catalog/offers': return json({ offers: [] });
      case '/api/catalog/leftover-data': return json({ data: this.leftovers });
      case '/api/catalog/leftover-data/remove':
        for (const data of this.leftovers.filter(({ id }) => id === body.id)) {
          if (body.data) data.paths = [];
          if (body.settings) data.settings = [];
        }
        this.leftovers = this.leftovers.filter((data) => data.paths.length || data.settings.length);
        return json({ job_id: 'job' });
      case '/api/catalog/install': return json(plans[body.id](body.optional ?? []));
      case '/api/catalog/uninstall/preview': return json({
        removals: [{ kind: 'tool', id: body.id, name: this.view(body.id).name, version: '1.2.0', reason: 'explicit' }], dropped_optional: [],
        data: [JSON.parse(JSON.stringify(this.leftovers[0]).replaceAll('old-notes', body.id))],
      });
      case '/api/catalog/uninstall':
        this.tools = this.tools.filter((view) => view.id !== body.id);
        return json({ job_id: 'job' });
      default:
    }
    if (path.startsWith('/api/catalog/jobs/')) return json({ id: 'job', status: 'completed', phase: 'finished', tool: null, error: null });
    if (path.startsWith('/api/catalog/plans/')) {
      if (path.includes('/fresh')) this.tools.push({ ...structuredClone(this.view('approval')), id: 'fresh-tool', name: 'Fresh tool', trusted: true });
      if (path.includes('/fresh')) this.ready('fresh-tool');
      if (path.includes('/reinstall/')) this.ready('changed');
      return json({ job_id: 'job' });
    }
    return refusal('unknown_route', 404);
  }
}
