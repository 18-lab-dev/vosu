# 0026: Keep Windows program files separate from per-user storage

**Status:** Accepted

Keep the portable ZIP and offer a per-user Windows installer. The installer
writes under `%LOCALAPPDATA%\Programs\vosu`, without elevation. It creates a
Start Menu shortcut and offers the daemon's existing opt-in Windows login
setting. Uninstall removes installed files and its own login entry, not
configuration or user data.

Use profile storage for a new installer layout or if the executable is in a
OneDrive root or cannot write to its directory. A writable ZIP copy without
portable state also reuses existing profile state for its release channel.
Existing portable state takes precedence; in the installer layout, only
portable configuration files can override profile storage. The updater's
working directory is not portable state. An archive launch still stops
before opening storage.

The installer does not own daemon updates. Both layouts use the exact same
verified portable ZIP and transactional executable replacement in writable,
non-OneDrive locations. No update launches an installer or relocates files.

See [Windows installation](../../README.md#windows-installer) for the user
contract and the [operations runbook](../operations/runbook.md#signpath-signing-setup)
for release signing.
