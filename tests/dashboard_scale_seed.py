#!/usr/bin/env python3
"""Seed a heavy dashboard and screenshot every page (manual evidence, not CI).

Starts an isolated `--features test-harness` daemon on its own ports (default
25350/25351, so it never collides with the 25150/25151 smokes) and fills it
with a realistic large setup:

- 40 overlays in the overlays folder, from several authors and resolutions;
- 26 web tools: `--tool` development tools (ready and blocked), drop-ins
  under `<data>/tools/` (trusted, untrusted, disabled, invalid, an
  index.html-only folder and a 1.x `tool.toml` package) and catalog installs,
  one of them with an update available;
- 20 plugins: the API fixture (`--plugin`), copies of the Hello plugin under
  `<data>/local-plugins/` left awaiting approval, approved (running), stopped,
  folder-trusted and failing (an unloadable library), catalog-installed
  plugins, and the bundled set;
- a catalog source with more tools, plugins and overlays on Available.

Then tests/dashboard_scale_screens.mjs screenshots every page at 1280x800 and
1920x1080 in both themes, plus the dialogs, into `--out`. States a local daemon
cannot produce (a supervised child runtime in backoff, migration intents, the
capability warning) are added to the real responses in the browser.

    python tests/dashboard_scale_seed.py --binary target/debug/vosu \
        --hello-library target/debug/libvosu_hello_plugin.so \
        --playwright-module <playwright index.mjs> --out /tmp/ux-scale/after

`--hold` keeps the daemon running after the screenshots for manual browsing.
Needs scripts/plugin-host-fixtures.py's environment (VOSU_M7_API_LIBRARY …).
"""
import argparse
import contextlib
import json
from http.server import SimpleHTTPRequestHandler
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

import smoke_process
from smoke_process import BINARY, NODE, ROOT, Daemon, api_plugin, curl, package_server, wait_for
import catalog_v2_fixture
from catalog_v2_fixture import Catalog, facts

OVERLAY_NAMES = [
    'Accuracy meter', 'PP counter', 'Hit error bar', 'Combo burst', 'Key overlay', 'Song progress', 'Rank card',
    'Mania judgements', 'Taiko drum', 'Catch fruit trail', 'Unstable rate', 'BPM graph', 'Strain graph',
    'Leaderboard', 'Map background', 'Mods display', 'Grade badge', 'Health bar', 'Star rating', 'Now playing',
    'Tournament scores', 'Chat ticker', 'Replay info', 'Spinner RPM', 'Slider breaks', 'Miss counter',
    'Pause counter', 'Session stats', 'Daily goal', 'Top plays', 'Profile banner', 'Skin preview',
    'Audio offset', 'Hit 100 counter', 'Hidden fade', 'Flashlight radius', 'Reading AR', 'Map stats',
    'Score difference', 'Retries counter',
]
AUTHORS = ['18-LAB', 'sxlvia', 'cyperdark', 'Kotrik', 'jerry', 'unknown']
RESOLUTIONS = ['400x100', '640x120', '1920x1080', '300x300', '800x60', '500x500']
OVERLAY_PAGE = '''<!doctype html><html><head><meta charset="utf-8"><title>{name}</title>
<style>html,body{{margin:0;height:100%;background:transparent;font:600 20px system-ui;color:#e9e6dc}}
div{{display:grid;place-items:center;height:100%;background:linear-gradient(90deg,{a},{b});border-radius:6px}}</style>
</head><body><div>{name}</div></body></html>
'''
COLOURS = ['#2b3a55', '#5a2b44', '#2b5546', '#55462b', '#3b2b55', '#2b4f55']


def seed_overlays(static):
    for index, name in enumerate(OVERLAY_NAMES):
        folder = static / name.lower().replace(' ', '-')
        folder.mkdir(parents=True)
        (folder / 'index.html').write_text(OVERLAY_PAGE.format(
            name=name, a=COLOURS[index % len(COLOURS)], b=COLOURS[(index + 2) % len(COLOURS)]))
        (folder / 'metadata.txt').write_text(
            f'Name: {name}\nAuthor: {AUTHORS[index % len(AUTHORS)]}\nVersion: 1.{index % 4}.0\n'
            f'Resolution: {RESOLUTIONS[index % len(RESOLUTIONS)]}\n')


def tool_copy(directory, tool_id, name, *, requires=True, missing=False):
    shutil.copytree(ROOT / 'tests/fixtures/tool-host-v2', directory)
    text = (ROOT / 'tests/fixtures/tool-host-v2/manifest.toml').read_text()
    text = text.replace("id = 'fixture-v2'", f"id = '{tool_id}'").replace("name = 'M3 browser fixture'", f"name = '{name}'")
    if not requires:
        text = text.split('[[requires]]')[0]
    if missing:
        text = text.replace('action:test.api.fixture.run', 'action:example.missing.run')
    (directory / 'manifest.toml').write_text(text)


def seed_tools(root, data):
    """Returns `--tool` arguments; drop-ins go under `<data>/tools/`."""
    args = []
    dev = ['Map analysis', 'Practice planner', 'Skin studio', 'Replay browser', 'Beatmap downloader',
           'Session notes', 'Stream deck bridge', 'Chat overlay editor']
    for index, name in enumerate(dev):
        directory = root / 'dev-tools' / f'dev-{index}'
        tool_copy(directory, f'dev-{name.lower().replace(" ", "-")}', name, requires=index % 3 == 0)
        args += ['--tool', str(directory)]
    for index, name in enumerate(['Lazer library sync', 'Tournament client', 'Hardware monitor']):
        directory = root / 'dev-tools' / f'blocked-{index}'
        tool_copy(directory, f'dev-blocked-{index}', name, missing=True)
        args += ['--tool', str(directory)]
    drop = data / 'tools'
    drop.mkdir(parents=True, exist_ok=True)
    for index, name in enumerate(['Mapset tagger', 'Collection manager', 'Offset helper', 'Mod presets',
                                  'Keybind trainer', 'Score exporter', 'Goal tracker', 'Theme picker',
                                  'Audio visualiser', 'Rank tracker']):
        tool_copy(drop / f'drop-{index}', f'drop-{name.lower().replace(" ", "-")}', name, requires=False)
    (drop / 'broken-manifest').mkdir()
    (drop / 'broken-manifest' / 'manifest.toml').write_text("kind = 'tool'\nid = 'broken-manifest'\nname = [unterminated\n")
    (drop / 'html-only').mkdir()
    (drop / 'html-only' / 'index.html').write_text('<!doctype html><title>Loose page</title>')
    shutil.copytree(ROOT / 'tests/fixtures/tool-host', drop / 'legacy-1x')
    return args


def hello_copy(directory, plugin_id, name, library, *, broken=False):
    source = ROOT / 'examples/plugins/hello-plugin'
    directory.mkdir(parents=True)
    for asset in ['manifest.toml', 'settings.schema.json', 'greet-args.schema.json', 'greet-result.schema.json']:
        shutil.copyfile(source / asset, directory / asset)
    text = (directory / 'manifest.toml').read_text()
    text = text.replace('id = "example.hello"', f'id = "{plugin_id}"').replace('name = "Hello plugin"', f'name = "{name}"')
    text = text.replace('example.hello.greet', f'{plugin_id}.greet')
    (directory / 'manifest.toml').write_text(text)
    (directory / 'lib').mkdir()
    target = directory / 'lib' / 'libvosu_hello_plugin.so'
    if broken:
        target.write_bytes(b'not a shared library')
    else:
        shutil.copyfile(library, target)


PLUGINS = [
    # (id suffix, name, fate)
    ('discord', 'Discord presence', 'run'), ('obs', 'OBS scene switcher', 'run'),
    ('twitch', 'Twitch chat bot', 'run'), ('spotify', 'Now playing (Spotify)', 'run'),
    ('lighting', 'Keyboard lighting', 'trust-folder'), ('stats', 'Local stats recorder', 'trust-folder'),
    ('heart', 'Heart-rate monitor', 'stop'), ('stream', 'Stream markers', 'stop'),
    ('replay', 'Replay uploader', 'wait'), ('tablet', 'Tablet area sync', 'wait'),
    ('webhook', 'Score webhook', 'wait'), ('broken', 'Broken build', 'fail'),
    ('mania', 'Mania key counter', 'run'), ('archive', 'Score archiver', 'run'),
]


def seed_plugins(data, library):
    local = data / 'local-plugins'
    for suffix, name, fate in PLUGINS:
        hello_copy(local / suffix, f'local.{suffix}', name, library, broken=fate == 'fail')


def headers_for():
    return catalog_v2_fixture.dashboard_headers()


def post(path, headers, data=None):
    status, body = curl(path, dashboard=True, method='POST', headers=headers, data=data if data is not None else {})
    return status, json.loads(body) if body else None


def roster():
    status, body = curl('/api/plugins', dashboard=True)
    assert status == 200, body
    return {plugin['id']: plugin for plugin in json.loads(body)['plugins'] if plugin.get('id')}


def settle_plugins(headers):
    plugins = wait_for(lambda: (lambda found: found if all(f'local.{s}' in found for s, _, _ in PLUGINS) else None)(roster()))
    for suffix, _name, fate in PLUGINS:
        plugin = plugins[f'local.{suffix}']
        if fate in ('run', 'stop', 'trust-folder', 'fail') and plugin.get('approval'):
            body = dict(plugin['approval'])
            if fate == 'trust-folder':
                body['trust_folder'] = plugin['provenance']['path']
            post(f'/api/plugins/local.{suffix}/approval', headers, body)
    time.sleep(2)
    plugins = roster()
    for suffix, _name, fate in PLUGINS:
        if fate == 'stop':
            post(f'/api/plugins/local.{suffix}/stop', headers, {'generation': plugins[f'local.{suffix}']['generation']})


def install(headers, kind, item, source):
    status, plan = post('/api/catalog/install', headers, {'kind': kind, 'id': item, 'source': source})
    assert status == 200 and not plan['errors'], plan
    status, job = post(f'/api/catalog/plans/{plan["plan_id"]}/confirm', headers, {
        'approve': [add['id'] for add in plan['adds'] if add.get('needs_approval')]})
    assert status == 200, job

    def completed():
        _, response = curl(f'/api/catalog/jobs/{job["job_id"]}', dashboard=True)
        result = json.loads(response)
        assert result['status'] != 'failed', result
        return result if result['status'] == 'completed' else None
    wait_for(completed, timeout=45)


def seed_catalog(catalog, library, headers, port_source):
    tools = [catalog.tool(f'catalog-{slug}', name, description=description) for slug, name, description in [
        ('timing', 'Timing point editor', 'Edit and nudge timing points while you play.'),
        ('mirror', 'Beatmap mirror', 'Download missing beatmaps from a mirror you choose.'),
        ('coach', 'Aim coach', 'Turns your recent plays into short drills.'),
        ('overlay-maker', 'Overlay maker', 'Build an overlay from blocks without code.'),
        ('profile', 'Profile card', 'A shareable card of your best plays.'),
        ('setlist', 'Tournament setlist', 'Plan a pool and track picks and bans.'),
    ]]
    installed_tools = [catalog.tool('catalog-calendar', 'Practice calendar', version='1.0.0',
                                    description='Plan practice sessions.'),
                       catalog.tool('catalog-lyrics', 'Lyrics viewer', description='Shows synced lyrics.')]
    overlays = [catalog.overlay(f'catalog-{slug}', name, description=description) for slug, name, description in [
        ('minimal-hud', 'Minimal HUD', 'Accuracy, combo and pp in one bar.'),
        ('stream-frame', 'Stream frame', 'Camera and gameplay frame with live stats.'),
        ('judgements', 'Judgement bars', 'Per-judgement counts with a live histogram.'),
        ('mania-keys', 'Mania key viewer', 'Shows key presses per column.'),
    ]]
    plugins = [catalog.plugin(f'acme.{slug}', 'process', library) for slug in ['presence', 'webcam', 'backup']]
    catalog.publish('heavy', tools=tools + installed_tools, overlays=overlays, plugins=plugins)
    catalog_v2_fixture.set_sources(headers, [port_source])
    refreshed = catalog_v2_fixture.api('refresh', headers, 'POST')
    assert refreshed['sources'][0]['status'] == 'ok', refreshed
    for tool in installed_tools:
        install(headers, 'tool', tool['id'], port_source)
    install(headers, 'plugin', 'acme.presence', port_source)
    install(headers, 'plugin', 'acme.backup', port_source)
    install(headers, 'overlay', 'catalog-minimal-hud', port_source)
    # A newer release of an installed tool: the Tools row shows the update.
    newer = catalog.tool('catalog-calendar', 'Practice calendar', version='1.1.0', description='Plan practice sessions.')
    catalog.publish('heavy', tools=tools + [newer, installed_tools[1]], overlays=overlays, plugins=plugins)
    catalog_v2_fixture.api('refresh', headers, 'POST')


def settle_tools(headers):
    def views():
        status, body = curl('/api/tools', dashboard=True)
        return json.loads(body)['tools'] if status == 200 else None
    tools = {view['id']: view for view in wait_for(views)}
    for tool_id in ['drop-mapset-tagger', 'drop-collection-manager', 'drop-offset-helper', 'drop-mod-presets',
                    'drop-keybind-trainer', 'drop-score-exporter']:
        if tool_id in tools and not tools[tool_id].get('trusted'):
            post(f'/api/tools/{tool_id}/trust', headers)
    for tool_id in ['drop-mod-presets', 'drop-score-exporter', 'dev-session-notes']:
        post(f'/api/tools/{tool_id}/disable', headers)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--binary', type=Path, default=BINARY)
    parser.add_argument('--hello-library', type=Path, required=True)
    parser.add_argument('--playwright-module', type=Path)
    parser.add_argument('--out', type=Path, default=Path(tempfile.gettempdir()) / 'ux-scale')
    parser.add_argument('--overlay-port', type=int, default=25350)
    parser.add_argument('--hold', action='store_true')
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    library = args.hello_library.resolve(strict=True)
    # Private ports: never the smokes' 25150/25151.
    smoke_process.OVERLAY_PORT, smoke_process.DASHBOARD_PORT = args.overlay_port, args.overlay_port + 1
    dashboard = f'http://127.0.0.1:{args.overlay_port + 1}'
    smoke_process.DASHBOARD = catalog_v2_fixture.DASHBOARD = dashboard
    args.out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='vosu-dashboard-scale-') as temporary, contextlib.ExitStack() as contexts:
        root = Path(temporary)
        static = root / 'static'
        seed_overlays(static)
        daemon = Daemon(binary, root, allowed='127.0.0.1,localhost', static=static)
        tool_args = seed_tools(root, daemon.data)
        seed_plugins(daemon.data, library)
        packages = root / 'packages'
        packages.mkdir()
        port = contexts.enter_context(package_server(SimpleHTTPRequestHandler, packages))
        host_range, triple = facts(binary)
        catalog = Catalog(packages, port, host_range, triple)
        daemon.environment['VOSU_CATALOG_TEST_SOCKET'] = f'127.0.0.1:{port}'
        with daemon.run(args.out / 'daemon.log', *tool_args, '--plugin', str(api_plugin(root))):
            headers = headers_for()
            seed_catalog(catalog, library, headers, catalog.source('heavy'))
            settle_plugins(headers)
            settle_tools(headers)
            time.sleep(2)
            summary = {
                'overlays': len(OVERLAY_NAMES),
                'tools': len(json.loads(curl('/api/tools', dashboard=True)[1])['tools']),
                'plugins': len(json.loads(curl('/api/plugins', dashboard=True)[1])['plugins']),
                'dashboard': dashboard,
            }
            print(json.dumps(summary), flush=True)
            if args.playwright_module:
                subprocess.run([NODE, str(ROOT / 'tests/dashboard_scale_screens.mjs'),
                                str(args.playwright_module.resolve(strict=True)), str(args.out.resolve()), dashboard],
                               cwd=ROOT, env=daemon.environment, check=True, timeout=900)
            if args.hold:
                print(f'Holding {dashboard}; press Ctrl-C to stop.', flush=True)
                with contextlib.suppress(KeyboardInterrupt):
                    while True:
                        time.sleep(1)


if __name__ == '__main__':
    main()
