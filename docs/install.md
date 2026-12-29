# Install, update and remove vosu

Downloads are on the [releases page](https://github.com/18-lab-dev/vosu/releases). To run a 2.0 alpha next to a 1.x install, read [Try an alpha](migration/2.0.md#try-an-alpha-without-moving-1x-data) first.

## Platform support

Run vosu as the same desktop user as osu!, never as root or Administrator. It only reads osu! processes of that user (the real UID on Linux, the primary-token user SID on Windows), so two desktop accounts need two vosu instances. Tournament and debug clients are filtered by command line.

| Platform | osu!stable | osu!lazer |
| --- | --- | --- |
| Linux | Experimental, through Wine; not verified for releases. If Wine does not expose the install directory, start vosu with `VOSU_OSU_PATH=/absolute/path/to/osu!`. vosu also reads the path from `${XDG_DATA_HOME:-$HOME/.local/share}/osuconfig/osupath`. | The official executable or AppImage, which must expose `osu!.deps.json`. A sandbox must allow process discovery and memory reads. |
| Windows | 32-bit client | 64-bit client |

Linux builds need glibc 2.35 or newer (Debian 12+, Ubuntu 22.04+, current Fedora and Arch) and the system `libelf.so.1` and `libz.so.1`; libbpf is linked statically. Process plugins need kernel 5.8 or newer and a working seccomp filter ([details](security.md#native-plugin-execution)).

After a game update, vosu may keep retrying while it looks for the new memory layout. That alone does not mean the game build is supported.

## Windows installer

`vosu-<version>-x86_64-pc-windows-msvc-setup.exe`, included in releases from 2.0 on, installs for your account under `%LOCALAPPDATA%\Programs\vosu` without elevation and adds a Start Menu shortcut. **Start vosu when I sign in** is optional and can be changed later under **Settings → General → Start at login**. `SHA256SUMS` in the release lists the digests of the installer and the ZIP.

The Windows files have no code signature yet, so SmartScreen may warn before the first start. Like all release files, they have an [OpenPGP signature](#verify-a-download).

## ZIP archive

`vosu-windows-v<version>.zip` and `vosu-linux-v<version>.zip` contain only `vosu.exe` or `vosu` and `LICENSE`. Extract the archive into a writable folder and start the executable from there. On Windows, vosu refuses to start from the temporary folder that opening a ZIP uses.

On Linux, run `chmod +x vosu` if your archive tool dropped the executable bit, then set up [memory access](#memory-access-on-linux). A per-user install that can update itself:

```sh
install -Dm755 vosu "$HOME/.local/bin/vosu"
install -Dm644 LICENSE "$HOME/.local/share/licenses/vosu/LICENSE"
```

To upgrade by hand, quit vosu and replace both files.

### Where Windows keeps the data

A writable ZIP copy keeps its data next to `vosu.exe` (the portable layout). The installer, and a fresh ZIP copy in a read-only or OneDrive folder, use your [Windows profile](configuration.md#files) instead.

- Portable data that already exists next to the executable, including a `prerelease` folder, always wins. vosu moves and deletes nothing. It warns if that folder is in OneDrive or not writable; move the executable and its data together to fix that. `--onedrive` hides the OneDrive notice and changes nothing else.
- Without portable data, vosu keeps using profile data that the same release channel already has, even after you move `vosu.exe` to a writable folder.
- In the installer folder, only portable configuration files override the profile. The updater's `.cache` folder does not count.
- When vosu falls back to the profile, it shows the chosen folders once at startup and logs them.

## Linux packages

```sh
# Debian 12+, Ubuntu 22.04+
sudo apt install ./vosu_*_amd64.deb
# Fedora
sudo dnf install ./vosu-*.x86_64.rpm
# Arch Linux
sudo pacman -U ./vosu-*-x86_64.pkg.tar.zst
```

The AUR has `vosu-bin` (the release package), `vosu` (the release, built from source) and `vosu-git` (the current `main`, built from source). To build `vosu-git` from a checkout, run `makepkg -si` in [`packaging/aur`](../packaging/aur/PKGBUILD); it needs the .NET 8 SDK.

Packages add an application menu entry and the `vosux` command, and set up [memory access](#memory-access-on-linux) on install and upgrade. If the host refuses that, the installation still succeeds and prints what to run. Packages ship no systemd service.

## Memory access on Linux

vosu reads the game with `process_vm_readv`. Where the kernel restricts that, the executable needs `CAP_SYS_PTRACE`, and vosu warns at startup if it is missing. Grant it as your normal desktop user, without `sudo`:

```sh
vosu --setup
```

**Grant permission** on the dashboard does the same. Repeat it after replacing the executable by hand or through a self-update, because a new file has no capabilities.

- Setup starts itself again through polkit's `pkexec`, which asks for your password. vosu never sees it. There is no `sudo` fallback, and `pkexec` and `setcap` must be root-owned and not writable by others. If authentication fails or is cancelled, the executable is unchanged.
- `pkexec` runs whatever file is at that path. If the executable or its folder is writable without root, as with a ZIP in your home directory, setup prints a warning first.
- `CAP_SYS_RESOURCE`, `CAP_PERFMON` and `CAP_BPF` are kept only if the eBPF process watcher works on your kernel. Otherwise vosu uses the kernel's process connector (CN_PROC) if it can, or polling. Setup prints the result. If it fails and cannot undo its changes, it tells you to check the executable before using it.
- A running vosu restarts itself in place to pick up the permission. The process ID and listening sockets stay; open WebSockets close with `1001` and reconnect. If it cannot gain the permission (`no_new_privs`, a `nosuid` filesystem, or a bounding set without `CAP_SYS_PTRACE`), setup says why instead. See [ADR 0028](decisions/0028-apply-setup-by-in-place-reexec.md).

`VOSU_PROCESS_EVENTS` selects how vosu notices osu! starting: `auto` (default: eBPF, then CN_PROC, then polling), `ebpf`, `cn-proc`, or `off`/`poll`. Do not run vosu as root to get around ptrace or eBPF limits.

## Verify a download

Release files from v1.0.1 on have an OpenPGP signature `<file>.sig` made with sxlvia's release key, fingerprint `6F0F 0D30 C09D 3A03 6246  A810 2CB6 524B B54B 2CDA` ([public key](../packaging/release-signing-key.asc)). 2.0 releases also sign `vosu_plugin.h`, the C header for native plugins.

```sh
gpg --import packaging/release-signing-key.asc
gpg --verify <file>.sig <file>
```

gpg must report a good signature from that fingerprint. Commits after v1.0.1 and later tags are signed with the same key. v1.0.2 has no signatures; check its files with GitHub's attestation:

```sh
gh release verify-asset v1.0.2 vosu-linux-v1.0.2.zip --repo 18-lab-dev/vosu
```

## Updates

vosu updates itself when it can write to its own folder. At every start it asks GitHub for a newer release, and with `ENABLE_AUTOUPDATE = true` it installs one. `--update=false` turns installing off for one start, `--update=true` on. The updater downloads the platform ZIP, checks its published SHA-256 digest, replaces the executable and rolls back if the new version does not start. The Windows installer copy updates the same way and never runs the setup program.

- Stable builds only see stable releases. Alphas also update to newer pre-releases.
- A new major version is never installed on its own. The dashboard shows it and asks you to confirm.
- On Windows, vosu does not update itself inside OneDrive. Move the executable and any portable data out first.
- If your user cannot write to the folder, as with a Linux package, the package manager owns updates and vosu does not check. There is no apt, dnf or pacman repository: download the new package and install it with the same command.

## Uninstall

Quit vosu from the tray first. On Linux, also turn off **Settings → General → Start at login**, or run `systemctl --user disable vosu.service` and delete `${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/vosu.service`.

- Windows installer: **Settings → Apps → Installed apps → vosu → Uninstall**. This removes the program, the shortcut and its Start at login entry, and keeps your data.
- ZIP: delete the executable and `LICENSE`. On Windows the folder may also hold your portable data.
- Packages: `sudo apt remove vosu`, `sudo dnf remove vosu` or `sudo pacman -R vosu` (`vosu-git` or `vosu-bin` from the AUR).

To delete your data as well, remove the [configuration, data and cache folders](configuration.md#files).
