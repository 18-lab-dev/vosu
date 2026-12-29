<div align="center">

<picture>
  <source media="(prefers-color-scheme: light)" srcset="assets/branding/vosu-banner-light.svg">
  <img src="assets/branding/vosu-banner.svg" alt="vosu" width="100%">
</picture>

<p>
  <a href="rust-toolchain.toml"><img alt="Rust 1.96.1" src="https://img.shields.io/badge/Rust-1.96.1-000000?style=flat-square"></a>
  <a href="docs/install.md#platform-support"><img alt="Linux: first-class" src="https://img.shields.io/badge/Linux-first--class-FCC624?style=flat-square"></a>
  <a href="docs/install.md#platform-support"><img alt="Windows: supported" src="https://img.shields.io/badge/Windows-supported-0078D4?style=flat-square"></a>
  <a href="LICENSE"><img alt="License: MIT OR Apache-2.0" src="https://img.shields.io/badge/License-MIT%20OR%20Apache--2.0-6e5494?style=flat-square"></a>
</p>

</div>

vosu reads live data from osu!stable and osu!lazer and serves it to overlays in OBS or a browser. It is a vibe-coded Rust implementation of [tosu](https://github.com/tosuapp/tosu)'s API for Windows and Linux, so overlays made for tosu work with it. On Linux, osu!stable (through Wine) is experimental.

## Install

Download vosu from the [releases page](https://github.com/18-lab-dev/vosu/releases).

On Windows, run the `-setup.exe` if the release has one. Otherwise extract the `vosu-windows` ZIP into its own folder and start `vosu.exe`. They have no Windows code signature yet, so SmartScreen may warn you.

On Linux, install the package:

```sh
# Debian 12+, Ubuntu 22.04+
sudo apt install ./vosu_*_amd64.deb
# Fedora
sudo dnf install ./vosu-*.x86_64.rpm
# Arch Linux, or vosu-bin from the AUR
sudo pacman -U ./vosu-*-x86_64.pkg.tar.zst
```

On other distributions, extract the `vosu-linux` ZIP and run `./vosu`.

The 2.0 alphas are marked as pre-releases there. An alpha keeps its settings and overlays in its own `prerelease` folders, so you can try the ZIP next to a 1.x install. Both use the same ports, so [run one at a time](docs/migration/2.0.md#try-an-alpha-without-moving-1x-data).

## First run

vosu opens its dashboard at <http://127.0.0.1:24051> and stays in the tray. Start osu! before or after it.

On Linux, vosu needs permission to read the game's memory. The packages set this up. With the ZIP, run `./vosu --setup` once and again after each update. Don't run vosu itself as root.

## Overlays

Install overlays from **Available** on the dashboard, or add your own with **Import .zip**. Each one gets an address like `http://127.0.0.1:24050/<overlay>/`. Click it on the overlay's card to copy it, then paste it into an OBS browser source.

To see overlays inside the game, use [vosulay](https://github.com/18-lab-dev/vosulay), either on its own or [as a vosu plugin](docs/tools/using.md#in-game-overlays).

## Coming from tosu

Quit tosu first, since both use port 24050. Your overlay addresses stay the same.

On Linux, the first start of a stable release copies tosu's settings and overlays into vosu's folders. tosu's own files stay as they are, so you can go back. On Windows, use the ZIP and copy `tosu.env`, `settings` and `static` next to `vosu.exe` before you start it. An alpha takes over no overlays. [More about switching](docs/migration/from-tosu.md)

## Documentation

- [Installing, updating and removing vosu](docs/install.md)
- [Settings, files and command line](docs/configuration.md)
- [Overlays](docs/overlays/using.md), [tools and plugins](docs/tools/using.md)
- [Upgrading from 1.x](docs/migration/2.0.md)
- [API v1](docs/v2/api-v1.md) and the [tosu-compatible routes](docs/v2/http-api.md)
- [Building from source and contributing](CONTRIBUTING.md), [developer documentation](docs/index.md)
- [Privacy](PRIVACY.md), [what vosu does on your system](docs/security.md), [reporting a vulnerability](SECURITY.md)

<!--
Restore this section once SignPath signs the Windows releases. Until SignPath Foundation approves the project, they are unsigned.

## Code signing policy

Free code signing provided by [SignPath.io](https://about.signpath.io), certificate by [SignPath Foundation](https://signpath.org). See the [code signing policy](CODE_SIGNING_POLICY.md).
-->

## License

Project-authored code and documentation are licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option, where the contributors have licensing authority. vosu began as a Rust port of tosu, whose copyright holder has permitted the tosu-derived code to be distributed under the same terms, with tosu credited.

Bundled assets, dependencies and pinned upstream code keep their own terms, listed in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md), the calculator's [license file](crates/vosu-pp/THIRD_PARTY_LICENSES.txt) and the [provenance audit](docs/provenance-audit.md). The vosu logo and icons are © 2026 sxlvia, [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/) ([terms](LICENSE), [usage](docs/branding.md)).
