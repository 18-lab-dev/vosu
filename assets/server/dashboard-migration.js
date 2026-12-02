// The 1.x -> 2.0 migration banner fed by `GET /api/dashboard/status`
// `migration_summary`: the one-time import receipt plus every official
// replacement / AF.2 transfer intent still awaiting the user. A resolved
// intent installs only through the ordinary plan review (`reviewPlan`), so
// approvals and confirmation stay the user's; the banner never confirms,
// approves or retries anything by itself (docs/v2/catalog-v2.md A8.2).
import { reviewPlan } from './dashboard-catalog-flow.js';

// Completed rows are history, not something to act on, so they are not shown.
const SHOWN = new Set(['pending', 'resolved', 'conflict', 'collision', 'unmanaged', 'retryable_error', 'installing']);
const MAX_MESSAGE = 240;

function text(value) {
  return typeof value === 'string' && value.trim() ? value.trim() : null;
}

function stringList(value) {
  if (!Array.isArray(value)) return [];
  return value.map((item) => text(item)).filter(Boolean);
}

function bounded(value) {
  const raw = text(value);
  if (!raw) return null;
  return raw.length > MAX_MESSAGE ? `${raw.slice(0, MAX_MESSAGE - 1)}…` : raw;
}

// A row is kept only when its identity fields and state have the declared
// types; anything else is dropped rather than shown with guessed text.
function normalizeIntent(raw) {
  if (!raw || typeof raw !== 'object') return null;
  const id = text(raw.intent_id);
  const legacyId = text(raw.legacy_id);
  const state = text(raw.status?.state);
  if (!id || !legacyId || !state || !SHOWN.has(state)) return null;
  const targetId = text(raw.target_id);
  if (state === 'resolved' && !targetId) return null;
  return {
    id,
    legacyId,
    source: text(raw.official_source),
    kind: text(raw.kind),
    targetId,
    state,
    candidates: stringList(raw.status.candidates),
    pathHint: bounded(raw.status.path_hint),
    message: bounded(raw.status.message),
  };
}

export function normalizeMigrationSummary(summary) {
  if (!summary || typeof summary !== 'object') return null;
  const disabledLegacyTools = stringList(summary.disabled_legacy_tools);
  const migratedSources = Number.isInteger(summary.migrated_sources) && summary.migrated_sources > 0
    ? summary.migrated_sources
    : 0;
  const intents = Array.isArray(summary.intents) ? summary.intents.map(normalizeIntent).filter(Boolean) : [];
  // `pending_replacements` predates `intents`; it is shown only when the
  // daemon sent no intent rows, so one replacement never appears twice.
  const pendingReplacements = intents.length ? [] : stringList(summary.pending_replacements);
  if (disabledLegacyTools.length === 0 && pendingReplacements.length === 0 && migratedSources === 0 && intents.length === 0) {
    return null;
  }
  return { disabledLegacyTools, pendingReplacements, migratedSources, intents };
}

export function migrationSummaryText(summary) {
  const parts = [];
  if (summary.migratedSources > 0) {
    parts.push(`${summary.migratedSources} catalog ${summary.migratedSources === 1 ? 'source' : 'sources'} migrated`);
  }
  if (summary.disabledLegacyTools.length > 0) {
    const label = summary.disabledLegacyTools.length === 1 ? 'disabled 1.x tool' : 'disabled 1.x tools';
    parts.push(`${label}: ${summary.disabledLegacyTools.join(', ')}`);
  }
  if (summary.pendingReplacements.length > 0) {
    const label = summary.pendingReplacements.length === 1 ? 'pending 2.0 replacement' : 'pending 2.0 replacements';
    parts.push(`${label}: ${summary.pendingReplacements.join(', ')}`);
  }
  if (summary.intents.length > 0) {
    const ready = summary.intents.filter((intent) => intent.state === 'resolved').length;
    parts.push(ready
      ? `${ready} 2.0 ${ready === 1 ? 'replacement is' : 'replacements are'} ready to install`
      : `${summary.intents.length} 2.0 ${summary.intents.length === 1 ? 'replacement' : 'replacements'} waiting`);
  }
  return parts.length ? `${parts.join(' · ')}.` : '';
}

export function intentDetail(intent) {
  switch (intent.state) {
    case 'resolved':
      return intent.kind === 'af2_cross_kind_transfer'
        ? `Ready: ${intent.targetId} takes over its data and settings once installed. 1.x files are copied, never moved.`
        : `Ready: ${intent.targetId} replaces it. 1.x files are copied, never moved.`;
    case 'pending':
      return 'Waiting for its catalog. Check catalogs once you are online.';
    case 'retryable_error':
      return `Catalog check failed${intent.message ? `: ${intent.message}` : ''}. It will be retried on the next check.`;
    case 'conflict':
      return intent.candidates.length
        ? `More than one catalog entry claims it (${intent.candidates.join(', ')}); nothing was picked.`
        : `Its catalog lists more than one replacement${intent.message ? ` (${intent.message})` : ''}; nothing was picked.`;
    case 'collision':
      return `2.0 data already exists${intent.pathHint ? ` at ${intent.pathHint}` : ''}; nothing was copied or overwritten, both copies are untouched.`;
    case 'unmanaged':
      return 'No 2.0 replacement is published yet; the 1.x install stays as it is.';
    case 'installing':
      return 'Installing…';
    default:
      return '';
  }
}

// Builds the banner on `element` and returns its `render(rawSummary)`.
// Identical summaries are not re-rendered, so the two-second status poll
// neither re-announces the live region nor replaces a button mid-click.
export function mountMigrationBanner({ element, requestJson, notify, setBusy, formatError }) {
  let lastKey = '';
  let dismissedKey = '';
  // The user's Details choice outlives re-renders; null follows the default.
  let expandedChoice = null;
  const busy = new Set();

  async function install(intent, control) {
    if (busy.has(intent.id)) return;
    busy.add(intent.id);
    setBusy?.(control, true, 'Preparing…');
    try {
      const plan = await requestJson('/api/catalog/install', {
        method: 'POST', body: JSON.stringify({ migration_intent: intent.id }),
      });
      await reviewPlan({
        plan, title: `Replace ${intent.legacyId} with ${intent.targetId}?`, requestJson, notify, errorText: formatError,
      });
    } catch (error) {
      notify?.(`Could not prepare ${intent.targetId}: ${formatError(error)}`, 'error', 5000);
    } finally {
      busy.delete(intent.id);
      setBusy?.(control, false);
    }
  }

  async function checkCatalogs(control) {
    setBusy?.(control, true, 'Checking…');
    try {
      await requestJson('/api/catalog/refresh', { method: 'POST' });
      notify?.('Catalogs checked.', 'info');
    } catch (error) {
      notify?.(`Could not check catalogs: ${formatError(error)}`, 'error', 5000);
    } finally {
      setBusy?.(control, false);
    }
  }

  function button(label, action, onClick) {
    const control = document.createElement('button');
    control.type = 'button';
    control.className = 'button button--sm';
    control.dataset.action = action;
    control.textContent = label;
    control.addEventListener('click', () => onClick(control));
    return control;
  }

  function intentRow(intent) {
    const item = document.createElement('li');
    item.className = 'migration-summary__intent';
    item.dataset.intent = intent.id;
    item.dataset.state = intent.state;
    const name = document.createElement('strong');
    name.textContent = intent.legacyId;
    const detail = document.createElement('span');
    detail.textContent = ` ${intentDetail(intent)}`;
    item.append(name, detail);
    if (intent.state === 'resolved') {
      item.append(' ', button(`Install ${intent.targetId}`, 'install-migration-intent', (control) => install(intent, control)));
    }
    return item;
  }

  return function render(rawSummary) {
    const summary = normalizeMigrationSummary(rawSummary);
    if (!summary) {
      dismissedKey = '';
      if (lastKey) {
        lastKey = '';
        element.replaceChildren();
        element.hidden = true;
      }
      return;
    }
    const key = JSON.stringify(summary);
    if (key === dismissedKey || key === lastKey) return;
    lastKey = key;
    const line = document.createElement('p');
    const title = document.createElement('strong');
    title.textContent = 'Imported from vosu 1.x: ';
    line.append(title, document.createTextNode(migrationSummaryText(summary)));
    // One line in the attention strip; the per-item rows and links sit
    // behind Details, open by default only when a replacement is ready to
    // install (the one thing here the user can act on right away).
    const details = document.createElement('div');
    details.className = 'migration-summary__details';
    details.id = 'migration-summary-details';
    if (summary.intents.length) {
      const list = document.createElement('ul');
      list.className = 'migration-summary__intents';
      list.append(...summary.intents.map(intentRow));
      details.append(list);
    }
    const links = document.createElement('div');
    links.className = 'migration-summary__links';
    if (summary.intents.some((intent) => intent.state === 'pending' || intent.state === 'retryable_error')) {
      links.append(button('Check catalogs', 'refresh-migration-catalogs', checkCatalogs));
    }
    const toolsLink = document.createElement('a');
    toolsLink.className = 'button button--sm';
    toolsLink.href = '/tools';
    toolsLink.textContent = 'Open Tools';
    const pluginsLink = document.createElement('a');
    pluginsLink.className = 'button button--sm';
    pluginsLink.href = '/plugins';
    pluginsLink.textContent = 'Open Plugins';
    links.append(toolsLink, pluginsLink);
    details.append(links);
    const expanded = expandedChoice ?? false;
    details.hidden = !expanded;
    const toggle = button(expanded ? 'Hide details' : 'Details', 'toggle-migration-details', () => {
      expandedChoice = details.hidden;
      details.hidden = !expandedChoice;
      toggle.textContent = expandedChoice ? 'Hide details' : 'Details';
      toggle.setAttribute('aria-expanded', String(expandedChoice));
    });
    toggle.setAttribute('aria-expanded', String(expanded));
    toggle.setAttribute('aria-controls', details.id);
    const actions = document.createElement('div');
    actions.className = 'migration-summary__actions';
    // The strip stays one line: the most useful step sits on it (install
    // the one ready replacement, or open the list when several are ready).
    const ready = summary.intents.filter((intent) => intent.state === 'resolved');
    if (ready.length === 1) {
      actions.append(button(`Install ${ready[0].targetId}`, 'install-migration-ready', (control) => install(ready[0], control)));
    } else if (ready.length > 1) {
      actions.append(button(`Review ${ready.length} replacements`, 'review-migration-ready', () => { if (details.hidden) toggle.click(); }));
    }
    actions.append(toggle);
    let dismissing = false;
    const dismiss = button('Dismiss', 'dismiss-migration-summary', async (control) => {
      if (dismissing) return;
      dismissing = true;
      setBusy?.(control, true, 'Dismissing…');
      try {
        await requestJson('/api/migration/dismiss', { method: 'POST' });
        dismissedKey = key;
        lastKey = '';
        element.replaceChildren();
        element.hidden = true;
        notify?.('Migration summary dismissed.', 'info');
      } catch (error) {
        notify?.(`Could not dismiss migration summary: ${formatError(error)}`, 'error', 5000);
        setBusy?.(control, false);
      } finally {
        dismissing = false;
      }
    });
    // Dismissal hides only the import receipt and unmanaged rows; the daemon
    // keeps returning rows that still need the user, so offering Dismiss for
    // those alone would be a button that changes nothing.
    const dismissable = summary.migratedSources > 0 || summary.disabledLegacyTools.length > 0
      || summary.pendingReplacements.length > 0 || summary.intents.some((intent) => intent.state === 'unmanaged');
    if (dismissable) actions.append(dismiss);
    element.replaceChildren(line, actions, details);
    element.hidden = false;
  };
}
