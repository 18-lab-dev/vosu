// Catalog v2 dialogs: the trust warning, install-plan review with its one
// confirmation, job progress and outcome, and uninstall preview. Each step
// only presents what the dashboard-only `/api/catalog/*` routes return; the
// backend owns every decision (docs/v2/catalog-v2.md "Install plan", "Trust").
import { createActionDialog } from './homepage-settings.js';
import { button, node } from './dashboard-catalog.js';
import { packageLink } from './dashboard-list.js';
import { approvalScope, backendCard, changesPart, dataQuestion, namespacesText, reviewParts, sizeText } from './dashboard-tool-backend.js';

// docs/v2/catalog-v2.md "Trust": shown verbatim immediately before every
// false→true grant. Nothing records that it was seen, so the next grant of
// the same source shows it again.
export const TRUST_WARNING = 'Plugins from this source can run in-process, with the same memory access as vosu itself. Only trust sources you control or know well.';

const changed = () => window.dispatchEvent(new CustomEvent('vosu:catalog-changed'));

function actions(...children) {
  const row = node('div', undefined, 'dialog-actions');
  row.append(...children);
  return row;
}

// Resolves true only when the user presses "Trust source" in this dialog.
export function confirmTrustGrant(source) {
  return new Promise((resolve) => {
    let granted = false;
    const { dialog, body } = createActionDialog('Trust this catalog source?', { dismiss: 'explicit' });
    dialog.classList.add('catalog-dialog');
    const warning = node('p', TRUST_WARNING, 'catalog-warning');
    warning.id = `trust-warning-${Date.now()}`;
    const target = node('p', undefined, 'catalog-dialog__source');
    target.append('Source: ', node('code', source));
    const cancel = button('Cancel', () => dialog.close());
    const grant = button('Trust source', () => { granted = true; dialog.close(); }, { className: 'button button-danger button-danger--solid' });
    grant.setAttribute('aria-describedby', warning.id);
    body.append(warning, node('p', 'Native code in its tools then also runs without asking you.'), target, actions(cancel, grant));
    dialog.addEventListener('close', () => resolve(granted), { once: true });
    cancel.focus();
  });
}

export async function pollJob(requestJson, jobId, onPhase) {
  for (;;) {
    const job = await requestJson(`/api/catalog/jobs/${encodeURIComponent(jobId)}`);
    onPhase?.(job);
    if (job.status !== 'running') return job;
    await new Promise((resolve) => window.setTimeout(resolve, 300));
  }
}

const LOAD_LABELS = {
  loaded: 'Loaded',
  'web-rescanned': 'Ready',
  approval_required: 'Needs approval',
  refused: 'Not loaded',
  failed: 'Load failed',
};

function packageHeading(item, known = item.name) {
  const name = known && known !== item.id ? known : null;
  if (!name) return [node('strong', item.id)];
  return [node('strong', name), ' ', node('code', item.id)];
}

// A tool's load report never covers its backend, so the outcome of a tool that
// has one is its own state in `GET /api/tools`, as its card shows it.
async function toolOutcomes(requestJson, adds) {
  const ids = adds.filter((add) => add.backend).map((add) => add.id);
  if (!ids.length) return [];
  const { tools = [] } = await requestJson('/api/tools');
  return ids.map((id) => tools.find((view) => view.id === id)).filter(Boolean).map((view) => {
    const card = backendCard(view);
    const ready = view.status === 'running';
    return { id: view.id, name: view.name, label: ready ? 'Ready' : card?.label ?? 'Not ready', detail: ready ? null : card?.line || view.status_detail, ready };
  });
}

// The job envelope says whether the commit succeeded; each plugin's load
// outcome comes from the status' `load_reports`. `known` are the display names
// the caller has, by package id.
async function outcome(requestJson, job, adds, known) {
  const ids = adds.filter((add) => !add.backend).map((add) => add.id);
  const names = new Map(adds.map((add) => [add.id, known[add.id] ?? add.name]));
  const box = node('div', undefined, 'catalog-outcome');
  box.setAttribute('role', 'status');
  if (job.status !== 'completed') {
    box.dataset.state = 'error';
    box.append(node('p', `Nothing was installed: ${job.error || 'the catalog job failed'}.`));
    return box;
  }
  box.dataset.state = 'ok';
  box.append(node('p', adds.every((add) => add.installed_version) ? 'Updated.' : 'Installed.'));
  let reports = [];
  let tools = [];
  try { reports = (await requestJson('/api/catalog/status')).load_reports ?? []; } catch (_error) { /* outcome still shown */ }
  try { tools = await toolOutcomes(requestJson, adds); } catch (_error) { /* outcome still shown */ }
  const matched = reports.filter((entry) => ids.includes(entry.id));
  const list = node('ul', undefined, 'catalog-outcome__list');
  for (const report of matched) {
    const item = node('li');
    item.dataset.load = report.status;
    const display = names.get(report.id);
    if (display && display !== report.id) item.append(node('strong', display), ' ', node('code', report.id));
    else item.append(node('code', report.id));
    item.append(` — ${LOAD_LABELS[report.status] ?? report.status}`);
    if (report.detail) item.append(node('span', `: ${report.detail}`, 'field-help'));
    list.append(item);
  }
  for (const tool of tools) {
    const item = node('li');
    item.dataset.load = tool.ready ? 'loaded' : 'failed';
    item.append(node('strong', tool.name), ' ', node('code', tool.id), ` — ${tool.label}`);
    if (tool.detail) item.append(node('span', `: ${tool.detail}`, 'field-help'));
    list.append(item);
  }
  if (list.childElementCount) box.append(list);
  const review = (href, label) => {
    const line = node('p', undefined, 'catalog-outcome__action');
    const link = node('a', label, 'button button--sm');
    link.href = href;
    line.append(link);
    box.append(line);
  };
  if (matched.some((report) => report.status === 'approval_required' || report.status === 'failed')) review('/plugins', 'Review in Plugins');
  const waiting = tools.find((tool) => !tool.ready);
  if (waiting) review(packageLink('tool', waiting.id), 'Show in Tools');
  return box;
}

const ADD_REASONS = { requested: 'Requested', dependency: 'Dependency', update: 'Updated too', optional: 'Optional' };

const versionStep = ({ installed_version: from, version }) => (from && from !== version ? `v${from} → v${version}` : `v${version}`);

// `approvals` are the checkboxes and `questions` the data-owner questions that
// this plan needs answered.
function addRow(add, name, approvals, questions) {
  const row = node('li', undefined, 'catalog-plan__add');
  row.dataset.planAdd = add.id;
  const head = node('p', undefined, 'catalog-plan__head');
  head.append(...packageHeading(add, name), ` · ${add.kind} ${versionStep(add)}`);
  const reason = node('span', ADD_REASONS[add.reason] ?? add.reason, 'badge');
  head.append(' ', reason);
  row.append(head);
  if (add.reason === 'update') {
    row.append(node('p', `The installed v${add.installed_version} does not work with this change.`, 'field-help'));
  }
  const source = node('p', undefined, 'catalog-plan__source');
  source.append('From ', node('code', add.source));
  if (add.fixture && !add.native) source.append(' (official fixture)');
  row.append(source);
  const changes = changesPart(add);
  if (changes) row.append(changes);
  if (add.backend) return toolRow(row, add, name ?? add.id, approvals, questions);
  if (add.native) {
    const facts = node('p', undefined, 'catalog-plan__facts');
    const trust = { 'official-fixture': 'Official fixture', official: 'Official source', trusted: 'Trusted source', user: 'Untrusted source' }[add.trust] ?? add.trust;
    facts.append(node('span', 'Native code', 'badge badge-warning'), ' ',
      node('span', add.runtime === 'in-process' ? 'Runs inside vosu' : 'Runs as a separate process', 'badge'), ' ',
      node('span', trust, 'badge'));
    row.append(facts);
    row.append(node('p', add.runtime === 'in-process'
      ? 'This plugin runs inside the vosu process with the same memory access as vosu.'
      : 'This plugin runs as its own process with your account’s access.', 'field-help'));
  }
  if (add.requires_internal_paths) {
    row.append(node('p', 'Can read the attached osu! client’s install paths (vosu.osu internal data). '
      + 'This is a disclosure, not a sandbox.', 'catalog-warning catalog-plan__d8'));
  }
  if (add.linux_user_namespaces) {
    row.append(node('p', namespacesText('plugin'), 'catalog-warning'));
  }
  if (add.needs_approval) row.append(approve(add.id, `Approve running ${add.id} ${add.version} from this exact source`, approvals));
  return row;
}

function approve(id, text, approvals) {
  const label = node('label', undefined, 'catalog-plan__approve');
  const check = node('input'); check.type = 'checkbox';
  check.dataset.approve = id;
  label.append(check, node('span', text));
  approvals.push(check);
  return label;
}

// A tool that brings native code: its page and that code in one review with
// one approval, and the data-owner question when there is one.
function toolRow(row, add, name, approvals, questions) {
  const { permissions, page_actions: pageActions, data_owner: question } = add.backend;
  row.append(...reviewParts({
    page: add.page_permissions ?? [], native: permissions, actions: pageActions,
    internalPaths: add.requires_internal_paths, namespaces: add.linux_user_namespaces,
  }));
  if (question) {
    const asked = dataQuestion(question, { name, id: add.id });
    questions.push(asked);
    row.append(asked.element);
  }
  if (add.needs_approval) {
    const box = node('div', undefined, 'review-approval');
    box.append(approve(add.id, `Allow ${name} ${add.version} to run its native code`, approvals), node('p', approvalScope(pageActions)));
    row.append(box);
  }
  return row;
}

// One optional provider: unchecked until the user chooses it.
function optionalRow(offer, checked, toggle) {
  const row = node('li', undefined, 'catalog-plan__option');
  const choice = node('label', undefined, 'catalog-plan__approve');
  const check = node('input'); check.type = 'checkbox';
  check.checked = checked;
  check.dataset.optional = offer.id;
  check.addEventListener('change', () => toggle(offer, check));
  const text = node('span');
  text.append('Also install ', ...packageHeading(offer), ` v${offer.version}`);
  choice.append(check, text);
  row.append(choice);
  if (offer.description) row.append(node('p', offer.description, 'field-help'));
  const source = node('p', undefined, 'catalog-plan__source');
  source.append(`Native plugin that ${offer.used_by.join(', ')} can use. From `, node('code', offer.source));
  row.append(source);
  return row;
}

const offerKey = (offer) => JSON.stringify([offer.source, offer.id]);

// Reviews one plan and confirms it once. Resolves with the finished job, or
// null when the user closed the review without confirming. `replan(optional)`
// requests the same installation with the chosen optional providers; the
// dialog then reviews that new plan, so approvals start over. `names` are the
// display names the caller knows, by package id; a plan carries only ids.
export function reviewPlan({ plan: firstPlan, title, names = {}, replan, requestJson, notify, errorText }) {
  return new Promise((resolve) => {
    let result = null;
    const { dialog, body } = createActionDialog(title, { dismiss: 'explicit' });
    dialog.classList.add('catalog-dialog', 'catalog-plan');
    dialog.addEventListener('close', () => resolve(result), { once: true });
    const review = (plan, chosen, failure) => {
      body.replaceChildren();
      renderReview({
        plan, chosen, names, failure, dialog, body, requestJson, notify, errorText,
        replan: replan && (async (next) => {
          const optional = [...next.values()].map((offer) => ({ id: offer.id, source: offer.source }));
          let changedPlan;
          let problem;
          try {
            changedPlan = await replan(optional);
            if (changedPlan.errors?.length) problem = changedPlan.errors.join('; ');
          } catch (error) { problem = errorText(error); }
          if (!dialog.open) return;
          if (problem) review(plan, chosen, `The selection was not changed: ${problem}`);
          else review(changedPlan, next);
        }),
        finished: (job) => { result = job; },
      });
    };
    review(firstPlan, new Map());
  });
}

function renderReview({ plan, chosen, names, failure: notice, replan, dialog, body, requestJson, notify, errorText, finished }) {
  dialog.dataset.planId = plan.plan_id;
  const adds = plan.adds ?? [];
  const errors = plan.errors ?? [];
  const updating = adds.some((add) => add.installed_version);
  const approvals = [];
  const questions = [];
  if (errors.length) {
    const failure = node('div', undefined, 'catalog-failures catalog-plan__errors');
    failure.setAttribute('role', 'alert');
    failure.append(node('p', 'This plan cannot be installed:'));
    const list = node('ul');
    for (const error of errors) list.append(node('li', error));
    failure.append(list);
    body.append(failure);
  } else {
    const native = adds.filter((add) => add.native).length;
    if (adds.length > 1) {
      body.append(node('p', `${adds.length} packages will be ${updating ? 'installed or updated' : 'installed'}`
        + `${native ? `, ${native} with native code` : ''}. Nothing changes unless all of them succeed.`));
    }
    const list = node('ol', undefined, 'catalog-plan__adds');
    list.dataset.count = String(adds.length);
    list.append(...adds.map((add) => addRow(add, names[add.id], approvals, questions)));
    body.append(list);
    const offers = new Map([...chosen, ...(plan.optional ?? []).map((offer) => [offerKey(offer), offer])]);
    if (replan && offers.size) {
      const options = node('fieldset', undefined, 'catalog-plan__options');
      options.append(node('legend', 'Optional extras'));
      const optionList = node('ul');
      const toggle = (offer, check) => {
        const next = new Map(chosen);
        if (check.checked) next.set(offerKey(offer), offer);
        else {
          next.delete(offerKey(offer));
          // An extra only this one could use goes with it.
          for (const [key, other] of next) if (other.used_by.every((id) => id === offer.id)) next.delete(key);
        }
        for (const control of body.querySelectorAll('button, input')) control.disabled = true;
        progress.textContent = 'Updating the plan…';
        replan(next).then(() => body.querySelector(`[data-optional="${CSS.escape(offer.id)}"]`)?.focus());
      };
      // Sorted, so a row keeps its place when it is chosen.
      const sorted = [...offers].sort(([a], [b]) => (a < b ? -1 : 1));
      optionList.append(...sorted.map(([key, offer]) => optionalRow(offer, chosen.has(key), toggle)));
      options.append(optionList);
      body.append(options);
    }
  }
  const progress = node('p', notice ?? '', 'field-help catalog-plan__progress');
  progress.setAttribute('role', 'status');
  const cancel = button(errors.length ? 'Close' : 'Cancel', () => dialog.close());
  const confirm = button(adds.length === 1 ? installVerb(adds[0]) : `Install ${adds.length} packages`, run, { className: 'button button-primary' });
  const hint = node('p', '', 'field-help catalog-plan__hint');
  // A radio answers its question before its change event reaches the body.
  const sync = () => {
    const unapproved = approvals.some((check) => !check.checked);
    const unanswered = questions.some((question) => !question.value());
    confirm.disabled = Boolean(errors.length) || !adds.length || unapproved || unanswered;
    hint.textContent = unanswered ? 'Choose what happens to the stored data to continue.' : unapproved ? 'Approve the native code to continue.' : '';
  };
  sync();
  const review = node('div', undefined, 'catalog-plan__review');
  review.append(...body.childNodes);
  review.addEventListener('change', sync);
  body.append(review, progress, actions(hint, cancel, confirm));
  dialog.tabIndex = -1;
  dialog.focus({ preventScroll: true });

  async function run() {
    confirm.disabled = true; cancel.disabled = true;
    for (const check of body.querySelectorAll('input')) check.disabled = true;
    progress.textContent = 'Starting…';
    try {
      const response = await requestJson(`/api/catalog/plans/${encodeURIComponent(plan.plan_id)}/confirm`, {
        method: 'POST',
        body: JSON.stringify({
          approve: approvals.map((check) => check.dataset.approve),
          ...(questions.length ? { data: Object.fromEntries(questions.map((question) => [question.id, question.value()])) } : {}),
        }),
      });
      const job = await pollJob(requestJson, response.job_id, (state) => { progress.textContent = `${state.phase}${state.tool ? ` ${state.tool}` : ''}…`; });
      finished(job);
      progress.textContent = '';
      body.insertBefore(await outcome(requestJson, job, adds, names), progress);
      if (job.status === 'completed') notify('Catalog installation finished.', 'success');
    } catch (error) {
      progress.textContent = '';
      const failure = node('p', `Not installed: ${errorText(error)}`, 'catalog-failures');
      failure.setAttribute('role', 'alert');
      body.insertBefore(failure, progress);
    } finally {
      confirm.remove(); hint.remove();
      cancel.disabled = false; cancel.textContent = 'Close'; cancel.focus();
      changed();
    }
  }
}

// `POST /api/catalog/install` then the review above. This is the one
// install affordance other dashboard views call, the D20 `ingame-page`
// notice included: `installFlow({ entry: { kind, id, source, name },
// requestJson, notify, errorText })` resolves with the finished job, or
// null when the review was closed unconfirmed, and rejects with the
// request's error when no plan was created (a source that is missing,
// disabled or never fetched). An entry the source does not list gets the
// backend's error plan, shown but never confirmable. It never confirms,
// approves or downloads by itself; every plan goes through `reviewPlan`.
// `title` replaces the usual "Install …?" or "Update …?".
export async function installFlow({ entry, title, requestJson, notify, errorText }) {
  const replan = planRequest(requestJson, { kind: entry.kind, id: entry.id, source: entry.source });
  const plan = await replan();
  const name = entry.name || entry.id;
  const requested = (plan.adds ?? []).find((add) => add.kind === entry.kind && add.id === entry.id);
  return reviewPlan({
    plan, title: title ?? `${requested ? installVerb(requested) : 'Install'} ${name}?`, names: { [entry.id]: name },
    replan, requestJson, notify, errorText,
  });
}

// What confirming one package's plan does.
function installVerb({ installed_version: from, version }) {
  if (!from) return 'Install';
  return from === version ? 'Reinstall' : 'Update';
}

// Requests a plan for `target`, optionally with chosen optional providers.
export const planRequest = (requestJson, target) => (optional = []) => requestJson('/api/catalog/install', {
  method: 'POST', body: JSON.stringify({ ...target, ...(optional.length ? { optional } : {}) }),
});

function dependentsList(error) {
  const dependents = Array.isArray(error?.detail?.dependents) ? error.detail.dependents : [];
  if (!dependents.length) return null;
  const list = node('ul', undefined, 'catalog-dependents');
  for (const dep of dependents) {
    const item = node('li');
    const title = dep.name && dep.name !== dep.id ? `${dep.name} (${dep.id})` : (dep.id ?? String(dep));
    item.append(
      node('strong', title),
      dep.kind ? ` (${dep.kind})` : '',
      dep.capability ? ` — requires ${dep.capability}${dep.range && dep.range !== '*' ? ` ${dep.range}` : ''}` : '',
    );
    list.append(item);
  }
  return list;
}

function pathList(...items) {
  const list = node('ul', undefined, 'catalog-data__paths');
  for (const content of items) {
    const item = node('li');
    item.append(...content);
    list.append(item);
  }
  return list;
}

// The exact files and folders that deleting one package's data removes.
const storedPaths = (data) => pathList(...data.paths.map((entry) => [node('code', entry.path), ` · ${sizeText(entry.bytes)}`]));

// Where its saved settings are. A file with a count is shared with other
// packages, so only this package's values in it go.
const storedSettings = (settings) => pathList(...settings.map(({ file, values }) => (values === null
  ? [node('code', file)]
  : [`${values} saved ${values === 1 ? 'setting' : 'settings'} in `, node('code', file)])));

const IN_USE = {
  tool: 'A tool folder that vosu was started with (--tool) uses this, so it stays.',
  plugin: 'Running code still uses this. After vosu restarts, you can delete it on the Plugins page.',
};

// Up to two choices for one package, its data and its saved settings. Both are
// off unless the user turns them on: nothing here is deleted implicitly.
function storedChoices(data, label, choices, verb = 'Also delete') {
  const box = node('div', undefined, 'catalog-data');
  const add = (part, text, contents) => {
    const choice = node('label', undefined, 'catalog-plan__approve');
    const check = node('input'); check.type = 'checkbox';
    check.dataset[part === 'data' ? 'removeData' : 'removeSettings'] = data.id;
    check.disabled = data.in_use;
    choice.append(check, node('span', text));
    choices.push({ check, part, target: { kind: data.kind, id: data.id } });
    box.append(choice, contents);
  };
  if (data.paths.length) add('data', `${verb} the data of ${label}`, storedPaths(data));
  if (data.settings.length) add('settings', `${verb} the saved settings of ${label}, including any passwords and API keys`, storedSettings(data.settings));
  if (data.in_use) {
    box.append(node('p', IN_USE[data.kind] ?? 'This is still in use, so it stays.', 'field-help'));
  }
  return box;
}

const chosenTargets = (choices, part) => choices.filter((choice) => choice.part === part && choice.check.checked).map(({ target }) => target);

// Preview, then the explicit data and settings choices per removed package,
// then the job.
export async function uninstallFlow({ target, name, requestJson, notify, errorText }) {
  const label = name || target.name || target.id;
  const request = { kind: target.kind, id: target.id, source: target.source };
  const { dialog, body } = createActionDialog(`Uninstall ${label}?`, { dismiss: 'explicit' });
  dialog.classList.add('catalog-dialog', 'catalog-uninstall');
  const cancel = button('Cancel', () => dialog.close());
  let preview;
  try {
    preview = await requestJson('/api/catalog/uninstall/preview', { method: 'POST', body: JSON.stringify(request) });
  } catch (error) {
    const failure = node('div', undefined, 'catalog-failures');
    failure.setAttribute('role', 'alert');
    failure.append(node('p', `Can't uninstall ${label}: ${errorText(error)}`));
    const deps = dependentsList(error);
    if (deps) failure.append(deps);
    body.append(failure, actions(cancel));
    cancel.textContent = 'Close'; cancel.focus();
    return null;
  }
  const choices = [];
  const list = node('ul', undefined, 'catalog-plan__adds');
  for (const removal of preview.removals ?? []) {
    const item = node('li', undefined, 'catalog-plan__add');
    item.dataset.removal = removal.id;
    const head = node('p', undefined, 'catalog-plan__head');
    head.append(...packageHeading(removal), ` · ${removal.kind} v${removal.version} `,
      node('span', removal.reason === 'explicit' ? 'Selected' : 'No longer needed', 'badge'));
    if (removal.fixture) head.append(' ', node('span', 'Official fixture', 'badge'));
    item.append(head);
    const data = (preview.data ?? []).find((entry) => entry.kind === removal.kind && entry.id === removal.id);
    if (data) item.append(storedChoices(data, removal.name || removal.id, choices));
    list.append(item);
  }
  const autoremoved = (preview.removals ?? []).filter((removal) => removal.reason !== 'explicit').length;
  body.append(node('p', autoremoved
    ? `Also removes ${autoremoved} dependency ${autoremoved === 1 ? 'plugin' : 'plugins'} nothing else needs.`
    : 'Nothing else depends on it.'), list);
  if (choices.length) {
    body.append(node('p', 'Anything you do not select stays on this computer.', 'field-help'));
  }
  for (const dropped of preview.dropped_optional ?? []) {
    body.append(node('p', `${dropped.consumer} loses its optional ${dropped.capability} from ${dropped.provider}.`, 'field-help'));
  }
  const progress = node('p', '', 'field-help');
  progress.setAttribute('role', 'status');
  body.append(progress);
  const controls = () => [...body.querySelectorAll('button, input')].filter((control) => !control.disabled);
  const run = async () => {
    const removal = { remove_data: chosenTargets(choices, 'data'), remove_settings: chosenTargets(choices, 'settings') };
    const paused = controls();
    for (const control of paused) control.disabled = true;
    try {
      const response = await requestJson('/api/catalog/uninstall', { method: 'POST', body: JSON.stringify({ ...request, ...removal }) });
      const job = await pollJob(requestJson, response.job_id, (state) => { progress.textContent = `${state.phase}…`; });
      if (job.status !== 'completed') throw new Error(job.error || 'uninstall failed');
      notify(`${label} was uninstalled.`, 'success');
      dialog.close();
    } catch (error) {
      progress.textContent = `Not uninstalled: ${errorText(error)}`;
      const deps = dependentsList(error);
      if (deps) progress.after(deps);
      for (const control of paused) control.disabled = false;
    } finally { changed(); }
  };
  const uninstall = button('Uninstall', run, { className: 'button button-danger' });
  const sync = () => {
    const deletes = choices.some(({ check }) => check.checked);
    uninstall.textContent = !choices.length ? 'Uninstall' : deletes ? 'Uninstall and delete selected' : 'Uninstall, keep data and settings';
    uninstall.classList.toggle('button-danger--solid', deletes);
  };
  for (const { check } of choices) check.addEventListener('change', sync);
  sync();
  body.append(actions(cancel, uninstall));
  cancel.focus();
  return preview;
}

const GONE = {
  plugin: 'This plugin is no longer installed.',
  tool: 'This tool is no longer installed.',
  overlay: 'This overlay is no longer in your overlay folder.',
};

// What removed packages of one kind left behind, as a folded section that is
// hidden while there is nothing. `load()` reads the list again.
export function mountLeftovers({ kind, ...context }) {
  const title = node('h2', `Data and settings of removed ${kind}s`); title.id = 'catalog-leftover-title';
  const count = node('span', '', 'catalog-installed__count');
  const summary = node('summary');
  summary.append(title, count);
  const items = node('ul', undefined, 'catalog-installed__list');
  const element = node('details', undefined, 'catalog-installed');
  element.id = 'catalog-leftover';
  element.hidden = true;
  element.setAttribute('aria-labelledby', title.id);
  element.append(summary, items);
  async function load() {
    let list = [];
    try { list = (await context.requestJson('/api/catalog/leftover-data')).data ?? []; } catch (_error) { /* a disabled catalog is named elsewhere */ }
    list = list.filter((data) => data.kind === kind);
    element.hidden = !list.length;
    count.textContent = String(list.length);
    items.replaceChildren(...list.map((data) => {
      const item = node('li', undefined, 'catalog-installed__item');
      item.dataset.leftover = data.id;
      const label = node('p');
      label.append(node('strong', data.id));
      const controls = node('div', undefined, 'tool-card__actions');
      controls.append(button('Delete…', () => deleteLeftoverData({ data, ...context, load }), {
        className: 'button button-danger', describe: `Delete what ${data.id} left behind`,
      }));
      const stored = node('div');
      stored.append(storedPaths(data));
      if (data.settings.length) stored.append(storedSettings(data.settings));
      item.append(label, stored, controls);
      return item;
    }));
  }
  return { element, load };
}

// What one removed package left behind: the same two choices, then the job.
function deleteLeftoverData({ data, load, requestJson, notify, errorText }) {
  const { dialog, body } = createActionDialog(`Delete what ${data.id} left behind?`, { dismiss: 'explicit' });
  dialog.classList.add('catalog-dialog', 'catalog-leftover');
  const progress = node('p', '', 'field-help');
  progress.setAttribute('role', 'status');
  const cancel = button('Cancel', () => dialog.close());
  const choices = [];
  const box = storedChoices(data, data.id, choices, 'Delete');
  const picked = (part) => chosenTargets(choices, part).length > 0;
  const remove = button('Delete selected', async () => {
    const choice = { kind: data.kind, id: data.id, data: picked('data'), settings: picked('settings') };
    const controls = [cancel, remove, ...choices.map(({ check }) => check)];
    for (const control of controls) control.disabled = true;
    try {
      const response = await requestJson('/api/catalog/leftover-data/remove', { method: 'POST', body: JSON.stringify(choice) });
      const job = await pollJob(requestJson, response.job_id, (state) => { progress.textContent = `${state.phase}…`; });
      if (job.status !== 'completed') throw new Error(job.error || 'nothing was deleted');
      notify(`Deleted what you selected of ${data.id}.`, 'success');
      dialog.close();
    } catch (error) {
      progress.textContent = errorText(error);
      for (const control of controls) control.disabled = false;
    } finally { load(); }
  }, { className: 'button button-danger button-danger--solid', disabled: true });
  for (const { check } of choices) {
    check.addEventListener('change', () => { remove.disabled = !choices.some((entry) => entry.check.checked); });
  }
  body.append(node('p', `${GONE[data.kind]} Deleting cannot be undone.`), box, progress, actions(cancel, remove));
  cancel.focus();
}

// Records-only: an installed dependency becomes explicitly requested.
export async function promote({ target, name, requestJson, notify, errorText }) {
  const label = name || target.name || target.id;
  try {
    await requestJson('/api/catalog/promote', {
      method: 'POST', body: JSON.stringify({ kind: target.kind, id: target.id, source: target.source }),
    });
    notify(`${label} is kept even when nothing needs it.`, 'success');
  } catch (error) { notify(`${label}: ${errorText(error)}`, 'error'); }
  changed();
}
