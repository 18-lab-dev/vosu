// The native half of a tool (docs/v2/tool-backends.md "Dashboard API"), shown
// as part of the one tool it belongs to: its card state, its Details section,
// and the parts of a review that the install plan, the approval and the local
// replacement share. Nothing here sends a request.
import { createActionDialog } from './homepage-settings.js';
import { button } from './dashboard-catalog.js';
import { el } from './dashboard-list.js';
import { reasonText, restartText } from './dashboard-runtime.js';

const list = (values) => (Array.isArray(values) ? values : []);
const nameOf = (view) => view.name || view.id;

export function capabilityText(id) {
  const value = String(id ?? '');
  if (value.startsWith('field:')) return `Read data · ${value.slice(6)}`;
  if (value.startsWith('action:')) return `Run action · ${value.slice(7)}`;
  if (value.startsWith('game:')) return `Game support · ${value.slice(5)}`;
  if (value.startsWith('resource:')) return `Read resource · ${value.slice(9)}`;
  return value;
}

export function sizeText(bytes) {
  if (bytes === null || bytes === undefined) return 'size unknown';
  if (bytes < 1000) return `${bytes} B`;
  const units = ['kB', 'MB', 'GB', 'TB'];
  let value = bytes / 1000;
  let unit = 0;
  while (value >= 999.5 && unit < units.length - 1) { value /= 1000; unit += 1; }
  return `${value < 10 ? value.toFixed(1) : Math.round(value)} ${units[unit]}`;
}

export const namespacesText = (kind) => `On Linux, this ${kind} can create user namespaces, which Chromium-style sandboxes need.`;

// ----------------------------------------------------------------- card

const CRASHES = new Set(['crash', 'exited', 'protocol_violation', 'pressure_timeout', 'transport_timeout', 'action_grace_expired']);
const RESTART = { key: 'backend-restart', label: 'Restart', verb: 'Restart' };

function failedCard(backend) {
  const { reason, origin, crash_events: crashes = 0 } = backend;
  if (reason === 'backend_changed' || reason === 'backend_unverified') {
    const label = reason === 'backend_changed' ? 'Files changed' : 'Files unreadable';
    if (origin?.kind === 'catalog') {
      return {
        label,
        line: reason === 'backend_changed'
          ? 'Its files differ from the installed ones, so it was not started.'
          : 'vosu could not check its files, so it was not started.',
        action: { key: 'reinstall', label: 'Reinstall…', verb: 'Reinstall' },
      };
    }
    return {
      label,
      line: reason === 'backend_changed'
        ? 'Its files changed, so it was not started. Restart checks them again.'
        : 'vosu could not check its files. Fix them, then restart it.',
      action: RESTART,
    };
  }
  if (CRASHES.has(reason)) {
    return {
      label: 'Crashed',
      line: crashes > 1 ? `It crashed ${crashes} times in the last 5 minutes, so vosu stopped it.` : `Stopped because ${reasonText(reason)}.`,
      action: RESTART,
    };
  }
  return { label: 'Stopped', line: reason ? `Stopped because ${reasonText(reason)}.` : 'Stopped after a failure.', action: RESTART };
}

// What the card says when the tool cannot be used because of its backend:
// `{ label, dot, line, action }`, with at most the one action that fixes it.
// `null` leaves the card to the tool's own status.
export function backendCard(view) {
  const { backend } = view;
  if (!backend || !['blocked', 'untrusted'].includes(view.status)) return null;
  switch (backend.state) {
    case 'approval_required':
      return {
        label: 'Needs approval', dot: 'warn', line: 'It runs native code. Check what it may do before it starts.',
        action: { key: 'backend-review', label: 'Review…', verb: 'Review and approve' },
      };
    case 'data_owner':
      return {
        label: 'Needs a decision', dot: 'warn', line: 'Another version of this tool left data here. Keep it or delete it?',
        action: { key: 'backend-data', label: 'Choose…', verb: 'Choose what happens to the data of' },
      };
    case 'failed':
      return { dot: 'error', ...failedCard(backend) };
    case 'backoff':
      return { label: 'Restarting', dot: 'warn', line: `${restartText(backend)}.`, action: { ...RESTART, label: 'Restart now' } };
    case 'waiting':
      // Its data from version 1. Any other wait is for a plugin, which the
      // tool's own status explains.
      if (backend.reason === 'migrating') return { label: 'Moving data', dot: 'busy', line: 'vosu is moving its data from version 1.', action: null };
      if (backend.reason === 'migration_failed') return { label: 'Data not moved', dot: 'error', line: `${backend.detail}.`, action: null };
      return null;
    case 'starting':
      return { label: 'Starting', dot: 'busy', line: '', action: null };
    case 'stopped':
      if (view.enabled === false) return { label: 'Disabled', dot: 'idle', line: '', action: { key: 'enable', label: 'Enable', verb: 'Enable' } };
      return { label: 'Updating', dot: 'busy', line: 'Its files are being replaced.', action: null };
    default:
      return null;
  }
}

// -------------------------------------------------------------- reviews

function part(title, ...content) {
  return el('section', { className: 'review-part' }, el('h3', { text: title }), ...content);
}

function capabilityItem({ id, version, optional }) {
  return el('li', { attrs: { title: `${id} ${version ?? ''}`.trim() } }, capabilityText(id),
    optional ? el('span', { className: 'review-list__note', text: ' if available' }) : null);
}

const capabilityItems = (requires, optional) => [
  ...list(requires).map((entry) => ({ ...entry, optional: false })), ...list(optional).map((entry) => ({ ...entry, optional: true })),
];

function reviewList(items) {
  return el('ul', { className: 'review-list' }, ...items);
}

// What a tool with a backend may do: its page, its native code, and what the
// page can ask that code for. `page` and `native` are permissions
// (`{ id, version, optional }`), `actions` are `{ name, title }`.
export function reviewParts({ page, native, actions, internalPaths, namespaces }) {
  const parts = [
    part('What its page may do in your browser', page.length
      ? reviewList(page.map(capabilityItem))
      : el('p', { className: 'field-help', text: 'Nothing beyond showing itself.' })),
    part('What its native code may do on this computer',
      el('p', { className: 'catalog-warning', text: 'It runs with your account’s access: it can read and change your files and use the network. vosu does not sandbox it.' }),
      native.length ? el('p', { className: 'review-part__intro', text: 'From vosu it also gets:' }) : null,
      native.length ? reviewList(native.map(capabilityItem)) : null,
      internalPaths ? el('p', { className: 'review-part__note', text: 'It can see where osu! and its files are installed on this computer.' }) : null,
      namespaces ? el('p', { className: 'review-part__note', text: namespacesText('tool') }) : null),
  ];
  if (actions.length) {
    parts.push(part('What the page can tell its native code to do', reviewList(actions.map((action) => el('li', { text: action.title, attrs: { title: action.name } })))));
  }
  return parts;
}

export function approvalScope(actions, folder = false) {
  return `${folder ? 'This allows this native code and later builds of it from the same folder.' : 'This allows exactly this native code. If it changes, vosu asks again.'}${actions.length
    ? ' The page can change without asking, and later versions of it can use the same actions.' : ''}`;
}

function change({ before, after }) {
  const { id } = after ?? before;
  const what = !before ? 'New' : !after ? 'Removed' : 'Changed';
  const details = [];
  if (before && after) {
    if (before.version !== after.version) details.push(`version ${before.version} → ${after.version}`);
    if (before.optional !== after.optional) details.push(after.optional ? 'now only if available' : 'now required');
  } else if (after?.optional) details.push('if available');
  return el('li', { attrs: { 'data-change': what.toLowerCase() } },
    el('strong', { text: `${what}: ` }), capabilityText(id), details.length ? ` (${details.join(', ')})` : '');
}

// What an update changes, first in its review.
export function changesPart(add) {
  if (!add.installed_version) return null;
  const changes = list(add.page_permission_changes);
  const items = changes.map(change);
  if (add.backend) {
    items.unshift(el('li', { attrs: { 'data-change': add.backend.changed ? 'changed' : 'same' } }, el('strong', { text: 'Native code: ' }),
      !add.backend.changed ? 'the same as now' : add.needs_approval ? 'changed, so it needs your approval' : 'changed'));
    if (!changes.length) items.push(el('li', { attrs: { 'data-change': 'same' } }, el('strong', { text: 'Page: ' }), 'may do the same as now'));
  }
  return items.length ? part(`What changes from v${add.installed_version}`, reviewList(items)) : null;
}

// ------------------------------------------------------------ data owner

// The version of `name` that an origin stands for. No recorded origin
// (`null`) means vosu does not know who stored the data.
function originText(origin) {
  if (origin?.kind === 'catalog') return ['the version from ', el('code', { text: origin.source })];
  return [origin?.kind === 'local' ? 'your local build' : 'an unknown version'];
}

function capitalized([first, ...rest]) {
  return [first[0].toUpperCase() + first.slice(1), ...rest];
}

function storedList({ paths, settings, secrets }) {
  return el('ul', { className: 'catalog-data__paths' },
    ...list(paths).map((entry) => el('li', {}, el('code', { text: entry.path }), ` · ${sizeText(entry.bytes)}`)),
    settings ? el('li', { text: `${settings} saved ${settings === 1 ? 'setting' : 'settings'}${secrets ? ', which may include passwords or API keys' : ''}` }) : null);
}

let questionId = 0;

// The data-owner question with its two answers, neither of them selected.
export function dataQuestion(question, { name, id, onChange = () => {} }) {
  const group = `data-owner-${++questionId}`;
  let value = null;
  const answer = (choice, label, help) => {
    const input = el('input', { attrs: { type: 'radio', name: group, value: choice, 'data-data-choice': id, 'aria-describedby': `${group}-${choice}` } });
    input.addEventListener('change', () => { value = choice; onChange(choice); });
    return el('div', { className: 'data-question__answer' },
      el('label', {}, input, el('span', {}, ...label)),
      el('p', { className: 'field-help', text: help, attrs: { id: `${group}-${choice}` } }));
  };
  const newer = originText(question.to);
  const element = el('div', { className: 'data-question', attrs: { 'data-data-question': id, role: 'radiogroup', 'aria-labelledby': group } },
    el('h3', { attrs: { id: group }, text: `Data of ${name} is already stored here. What should happen to it?` }),
    el('p', {}, ...capitalized(originText(question.from)), ' stored this:'),
    storedList(question),
    answer('hand_over', ['Let ', ...newer, ' use it'],
      `It can then read all of this${question.secrets ? ', including any passwords and API keys' : ''}. Nothing is copied or moved.`),
    answer('delete', ['Delete it'], `${name} starts empty. This cannot be undone.`),
    el('p', { className: 'field-help', text: 'If you cancel, the data stays as it is and is not shared.' }));
  return { element, id, value: () => value };
}

// --------------------------------------------------------------- dialogs

function reviewDialog(title, { notice, confirmLabel, describe, danger = false }) {
  const { dialog, body } = createActionDialog(title, { dismiss: 'explicit' });
  dialog.classList.add('catalog-dialog', 'tool-review');
  dialog.tabIndex = -1;
  if (notice) body.append(el('p', { className: 'catalog-failures', text: notice, attrs: { role: 'alert' } }));
  let confirmed = false;
  const cancel = button('Cancel', () => dialog.close());
  const confirm = button(confirmLabel, () => { confirmed = true; dialog.close(); }, {
    className: `button ${danger ? 'button-danger button-danger--solid' : 'button-primary'}`, describe,
  });
  return {
    body,
    confirm,
    // Resolves with `result()` once confirmed, or `null` when closed.
    run(result) {
      body.append(el('div', { className: 'dialog-actions' }, cancel, confirm));
      dialog.focus({ preventScroll: true });
      return new Promise((resolve) => {
        dialog.addEventListener('close', () => resolve(confirmed ? result() : null), { once: true });
      });
    },
  };
}

function facts(entries) {
  return el('dl', { className: 'v-facts' }, ...entries.filter(([, value]) => value)
    .flatMap(([term, value]) => [el('dt', { text: term }), el('dd', {}, ...[value].flat())]));
}

const internalPaths = (entries) => entries.some(({ id }) => /^field:vosu\.osu\.internal(\.|$)/.test(id));

// The one review of an installed tool that is not approved yet. Resolves with
// the body of `POST …/backend/approval`, or `null`.
export function reviewBackend(view, { notice } = {}) {
  const name = nameOf(view);
  const { backend } = view;
  const { approval, origin } = backend;
  const native = capabilityItems(backend.requires, backend.optional);
  const actions = list(backend.page_actions);
  const review = reviewDialog(`Approve ${name}?`, { notice, confirmLabel: 'Approve and start', describe: `Approve and start ${name}` });
  review.body.append(
    facts([
      ['Version', view.version ? `v${view.version}` : null],
      ['From', approval.folder ? el('code', { text: approval.folder })
        : origin?.kind === 'catalog' ? el('code', { text: origin.source }) : 'A local package you added'],
    ]),
    ...reviewParts({
      page: capabilityItems(view.requires, view.optional), native, actions,
      internalPaths: internalPaths(native), namespaces: backend.linux_user_namespaces,
    }),
    el('details', { className: 'review-digests' }, el('summary', { text: 'Checksums' }), facts([
      ['Native code', el('code', { text: approval.backend_sha256 })],
      ['Library', el('code', { text: approval.library_sha256 })],
    ])),
  );
  const folder = approval.folder ? el('input', { attrs: { type: 'checkbox' } }) : null;
  if (folder) {
    folder.checked = approval.trusted_folder === true;
    review.body.append(el('div', {}, el('label', { className: 'catalog-plan__approve' }, folder, el('span', { text: 'Also allow later builds from this folder' })),
      el('p', { className: 'field-help', text: 'New builds then start without asking, unless one asks for more than this one. Choose it only for a folder that you control.' })));
  }
  const scope = el('p', { text: approvalScope(actions, folder?.checked) });
  folder?.addEventListener('change', () => { scope.textContent = approvalScope(actions, folder.checked); });
  review.body.append(scope);
  return review.run(() => ({
    manifest_sha256: view.manifest_sha256,
    backend_sha256: approval.backend_sha256,
    library_sha256: approval.library_sha256,
    ...(folder?.checked ? { trust_folder: approval.folder } : {}),
  }));
}

// Resolves with the body of `POST …/backend/data`, or `null`.
export function chooseData(view, { notice } = {}) {
  const name = nameOf(view);
  const question = view.backend.data_owner;
  const review = reviewDialog(`Stored data of ${name}`, { notice, confirmLabel: 'Continue' });
  const { confirm } = review;
  confirm.disabled = true;
  const asked = dataQuestion(question, {
    name, id: view.id,
    onChange: (choice) => {
      confirm.disabled = false;
      confirm.textContent = choice === 'delete' ? 'Delete the data' : 'Use the data';
      confirm.className = `button ${choice === 'delete' ? 'button-danger button-danger--solid' : 'button-primary'}`;
    },
  });
  review.body.append(asked.element);
  return review.run(() => ({ choice: asked.value(), from: question.from, to: question.to }));
}

// The one confirmation of "Replace with local build…". `question` is present
// when the build would take over data of another version. Resolves with
// whether the user confirmed.
export async function confirmLocalBuild({ name, file, question }) {
  const review = reviewDialog(`Replace ${name} with a local build?`, { confirmLabel: 'Replace', describe: `Replace ${name} with ${file}` });
  review.body.append(
    el('p', {}, `vosu replaces ${name} with `, el('code', { text: file }), ` and starts it. If it does not start, the current version comes back.`),
    el('p', { className: 'catalog-warning', text: 'By replacing, you approve any native code in exactly this file. Native code runs with your account’s access: it can read and change your files and use the network.' }));
  if (question) {
    review.body.append(el('div', { className: 'data-question', attrs: { 'data-data-handover': '' } },
      el('p', {}, 'Your build also takes over what ', ...originText(question.from), ' stored:'),
      storedList(question),
      el('p', { className: 'field-help', text: 'Nothing is copied or moved.' })));
  } else {
    review.body.append(el('p', { className: 'field-help', text: 'Its data and settings stay.' }));
  }
  review.body.append(el('p', { className: 'field-help', text: `To go back, choose “Use the catalog version…” in the ⋯ menu of ${name}.${question ? ' vosu then asks about this data again.' : ''}` }));
  return await review.run(() => true) === true;
}

// --------------------------------------------------------------- Details

const WAIT_LABELS = { migrating: 'Waiting for its data from version 1', migration_failed: 'Waiting for its data from version 1' };
const STATE_LABELS = {
  running: 'Running',
  starting: 'Starting',
  backoff: 'Restarting',
  failed: 'Stopped',
  waiting: 'Waiting for a plugin',
  approval_required: 'Waiting for your approval',
  data_owner: 'Waiting for your decision about stored data',
  stopped: 'Not running',
};

function approvalText({ required, approved, trusted_folder: trustedFolder, folder }) {
  if (!required) return 'Not needed for this source';
  if (trustedFolder) return ['Every build from ', el('code', { text: folder })];
  return approved ? 'Approved by you' : 'Not approved';
}

// The drawer's Backend section: the one place that names the two halves.
// `actions` are the caller's own buttons.
export function backendSection(view, actions) {
  const { backend } = view;
  if (!backend) return null;
  const native = capabilityItems(backend.requires, backend.optional);
  const pageActions = list(backend.page_actions);
  const problem = backend.detail || (backend.reason ? reasonText(backend.reason) : '');
  return el('section', { className: 'dep-section', attrs: { 'data-section': 'backend', 'aria-label': 'Backend' } },
    el('h4', { className: 'dep-section__title', text: 'Backend' }),
    el('p', { className: 'field-help', text: 'Native code that only this tool uses. It runs on this computer with your account’s access.' }),
    facts([
      ['State', (backend.state === 'waiting' && WAIT_LABELS[backend.reason]) || (STATE_LABELS[backend.state] ?? backend.state)],
      [backend.state === 'running' ? 'Last problem' : 'Reason', ['approval_required', 'data_owner'].includes(backend.state) ? null : problem],
      ['Approval', approvalText(backend.approval)],
      ['May use', native.length ? reviewList(native.map(capabilityItem)) : null],
      ['Page actions', pageActions.length ? reviewList(pageActions.map((action) => el('li', { text: action.title }))) : null],
    ]),
    el('div', { className: 'v-row' }, ...actions));
}
