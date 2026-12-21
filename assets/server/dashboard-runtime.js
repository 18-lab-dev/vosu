// Native code in its own process, as a person sees it: why it stopped and what
// it printed. Shared by the Plugins page and by the tools that bring a backend.
import { createActionDialog } from './homepage-settings.js';
import { button } from './dashboard-catalog.js';
import { el } from './dashboard-list.js';
import { copyText, flashCopied } from './dashboard-pages.js';

// What each `reason` means to a person (plugin-abi.md §7.6 stages and loss
// reasons, tool-backends.md); anything else is shown as its code.
const REASONS = {
  approval: 'it has not been approved',
  load: 'its package could not be read',
  create: 'it failed to start',
  crash: 'it crashed while starting',
  timeout: 'it did not finish starting in time',
  security: 'its security setup failed',
  library: 'its library could not be loaded',
  abi: 'it was built for another version of vosu',
  generation: 'vosu was updated; restart vosu',
  exited: 'it exited unexpectedly',
  protocol_violation: 'it sent vosu something invalid',
  pressure_timeout: 'it stopped responding',
  transport_timeout: 'it lost contact with vosu',
  action_grace_expired: 'it ignored a cancelled action',
  refused: 'vosu refused to start it',
  dashboard_disabled: 'the dashboard is turned off in vosu.toml',
};

export const reasonText = (reason) => (reason ? REASONS[reason] ?? reason : '');

// "Restarting in 8 s · 2 crashes in the last 5 minutes"
export function restartText({ restart_delay_ms: delay, crash_events: crashes = 0 }) {
  const seconds = Math.max(1, Math.round((delay ?? 0) / 1000));
  return `Restarting in ${seconds} s · ${crashes} crash${crashes === 1 ? '' : 'es'} in the last 5 minutes`;
}

// The captured output behind `url` (`{"id", "lines"}`), with Refresh and Copy.
export function openLogs({ url, name, requestJson, notify, setBusy, errorText }) {
  const { dialog, body } = createActionDialog(`${name} · Logs`);
  dialog.classList.add('logs-dialog');
  let currentLines = [];
  let requestId = 0;
  let activeController = null;
  const refresh = button('Refresh', () => load({ manual: true }), { describe: `Refresh logs for ${name}` });
  refresh.dataset.logsAction = 'refresh';
  const copy = button('Copy', async () => {
    if (currentLines.length === 0) return;
    try {
      await copyText(currentLines.join('\n'));
      flashCopied(copy);
      notify('Logs copied.', 'success', 2600);
    } catch (error) {
      notify(`Could not copy logs: ${errorText(error)}`, 'error');
    }
  }, { describe: `Copy logs for ${name}`, disabled: true });
  copy.dataset.logsAction = 'copy';
  const notice = el('p', { className: 'field-help logs-dialog__status', text: 'Loading logs…', attrs: { role: 'status' } });
  // Focusable, so that the keyboard can scroll it.
  const output = el('pre', { className: 'logs-dialog__output', attrs: { hidden: true, tabindex: '0', 'aria-label': `Logs of ${name}` } });
  body.append(el('div', { className: 'logs-dialog__actions' }, refresh, copy), notice, output);

  dialog.addEventListener('close', () => {
    requestId += 1;
    activeController?.abort();
    activeController = null;
  }, { once: true });

  function show(lines, message) {
    currentLines = lines;
    output.textContent = lines.join('\n');
    output.hidden = lines.length === 0;
    output.scrollTop = output.scrollHeight;
    notice.textContent = message;
    notice.hidden = !message;
    copy.disabled = lines.length === 0;
  }

  async function load({ manual = false } = {}) {
    const idForRequest = ++requestId;
    activeController?.abort();
    const controller = new AbortController();
    activeController = controller;
    if (manual) setBusy(refresh, true, 'Refreshing…');
    try {
      const payload = await requestJson(url, { signal: controller.signal });
      if (idForRequest !== requestId || !dialog.open) return;
      const lines = Array.isArray(payload?.lines) ? payload.lines.map(String) : [];
      show(lines, lines.length ? '' : 'No stdout/stderr output captured yet.');
    } catch (error) {
      if (idForRequest !== requestId || !dialog.open || error?.name === 'AbortError') return;
      show([], `Could not load logs: ${errorText(error)}`);
    } finally {
      if (activeController === controller) activeController = null;
      if (manual && idForRequest === requestId) setBusy(refresh, false);
    }
  }
  load();
}
