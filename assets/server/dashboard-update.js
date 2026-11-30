// A major update installs only after the notice's consent checkbox is ticked;
// the server refuses a major update request that lacks `consent: true`.
const POLL_DELAYS_MS = [500, 750, 1000, 1250, 1500, 2000, 2000, 2000, 2000, 2000, 2500, 2500, 2500, 2500, 2500];

function wait(ms) {
  return new Promise((resolve) => window.setTimeout(resolve, ms));
}

async function waitForRestart(requestJson) {
  let sawDrop = false;
  for (let attempt = 0; attempt < POLL_DELAYS_MS.length; attempt += 1) {
    await wait(POLL_DELAYS_MS[attempt]);
    try {
      const status = await requestJson('/api/dashboard/status');
      if (sawDrop || attempt >= 1) return status;
    } catch (_error) {
      sawDrop = true;
    }
  }
  return null;
}

export function createAppUpdater({ pending, requestJson, notify, errorText, setBusy }) {
  return async function runAppUpdate(button) {
    if (pending.has('app-update')) return;
    const notice = document.querySelector('#update-notice');
    const chip = document.querySelector('.status-update');
    const isMajor = notice?.dataset.major === 'true';
    const consented = notice?.querySelector('[data-role="major-update-consent"]')?.checked ?? false;
    if (isMajor && !consented) {
      notify('Confirm you have read the release notes before installing a major update.', 'error', 5000);
      return;
    }
    pending.add('app-update');
    setBusy(button, true, 'Updating…');
    try {
      const payload = await requestJson('/api/runUpdates', {
        method: 'POST',
        body: JSON.stringify({ consent: isMajor }),
      });
      if (payload.status === 'majorAvailable') {
        notify('vosu requires confirmation before installing a major update.', 'error', 5000);
        setBusy(button, false);
        return;
      }
      if (payload.status === 'latest') {
        notify('vosu is already up to date.', 'info');
        if (notice) notice.hidden = true;
        if (chip) chip.hidden = true;
        setBusy(button, false);
        return;
      }
      if (payload.status === 'noFiles') {
        notify('No update package found for this platform.', 'warn', 5000);
        setBusy(button, false);
        return;
      }
      if (payload.status === 'updated') {
        if (notice) notice.hidden = true;
        if (chip) chip.hidden = true;
        notify('Installing update and restarting vosu…', 'info', 0);
        const restarted = await waitForRestart(requestJson);
        if (restarted) {
          notify('vosu has restarted.', 'success', 0, {
            label: 'Reload',
            run: () => window.location.reload(),
          });
        } else {
          notify('vosu is still restarting. Reload once it is back.', 'info', 0, {
            label: 'Reload',
            run: () => window.location.reload(),
          });
        }
        return;
      }
      notify('vosu finished updating.', 'success');
      if (notice) notice.hidden = true;
      if (chip) chip.hidden = true;
    } catch (error) {
      notify(`vosu could not update: ${errorText(error)}`, 'error', 5000);
      setBusy(button, false);
    } finally {
      pending.delete('app-update');
    }
  };
}

function normalizeCheckedUpdate(result, status) {
  const raw = result?.update && typeof result.update === 'object' ? result.update : result;
  const version = typeof raw?.version === 'string' ? raw.version.trim() : '';
  if (!version) return null;
  const releaseUrl = raw.release_url ?? raw.releaseUrl ?? result?.release_url ?? result?.releaseUrl;
  return {
    ...raw,
    version,
    major: raw.major === true || status === 'majorAvailable',
    ...(releaseUrl !== undefined ? { release_url: releaseUrl } : {}),
  };
}

export function createUpdateChecker({ pending, requestJson, notify, errorText, setBusy, onUpdateAvailable }) {
  return async function checkAppUpdates(button) {
    if (pending.has('check-updates')) return;
    pending.add('check-updates');
    setBusy(button, true, 'Checking…');
    try {
      const result = await requestJson('/api/updater/check', { method: 'POST' });
      const status = typeof result?.status === 'string' ? result.status : '';
      if (status === 'latest') {
        notify('vosu is already up to date.', 'info');
      } else if (status === 'managedExternally') {
        notify('Updates are managed externally.', 'info');
      } else if (status === 'noFiles') {
        notify('No update package found for this platform.', 'warn', 5000);
      } else if (status === 'available' || status === 'majorAvailable') {
        const update = normalizeCheckedUpdate(result, status);
        if (!update) {
          notify('Could not check for updates: missing update version.', 'error', 5000);
          return;
        }
        onUpdateAvailable?.(update);
        notify('Update available.', 'info');
      } else if (status === 'error') {
        const message = typeof result.message === 'string' && result.message.trim()
          ? result.message.trim()
          : 'Could not check for updates.';
        notify(message, 'error', 5000);
      } else {
        notify('Could not check for updates.', 'error', 5000);
      }
    } catch (error) {
      notify(`Could not check for updates: ${errorText(error)}`, 'error', 5000);
    } finally {
      setBusy(button, false);
      pending.delete('check-updates');
    }
  };
}
