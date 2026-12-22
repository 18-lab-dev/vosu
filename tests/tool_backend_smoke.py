#!/usr/bin/env python3
"""A tool with a native backend against an isolated test-harness daemon.

Every version of `examples/tools/hello-backend` here runs the example's real
library in a real `vosu plugin-host` process. A local catalog lists them.
The browser (tests/tool_backend_browser.mjs) installs and updates through the
dashboard and opens the tool's page; the HTTP phase does what a user cannot
click: crashes, tampering, outsiders and `vosux`.

A binary built with `local-official-builds` also replaces an official tool
with a local build. Linux only: it kills processes and follows them by id.
Only test ports 25150/25151 are used.
"""
import argparse
from contextlib import ExitStack
from http.server import SimpleHTTPRequestHandler
import io
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import tempfile
import zipfile

from catalog_v2_fixture import Catalog, api, dashboard_headers, facts, set_sources
from smoke_process import BINARY, OVERLAY, ROOT, Daemon, curl, package_server, wait_for

TOOL = 'hello-backend'
EXAMPLE = ROOT / 'examples/tools/hello-backend'
ACTION = f'tool.{TOOL}.greet'
SECRET = 'sentinel-backend-secret-91ac'
PAGE_SETTINGS = [{'uniqueID': 'compact', 'type': 'checkbox', 'title': 'Compact list', 'value': False}]
BACKEND_SETTINGS = [
    {'uniqueID': 'rate', 'type': 'number', 'title': 'Rate', 'value': 1},
    {'uniqueID': 'token', 'type': 'password', 'title': 'API token', 'value': ''},
]


class Quiet(SimpleHTTPRequestHandler):
    def log_message(self, *_args):
        pass


class Hello:
    """Packages of the example, differing only in what a test changes."""

    def __init__(self, catalog, library, checker, scratch):
        self.catalog, self.library, self.checker, self.scratch = catalog, library, checker, scratch
        self.manifest = (EXAMPLE / 'manifest.toml').read_text(encoding='utf-8')

    def files(self, version, *, native='one', cli=False, page_wants='', library=None):
        """`native` lies below the backend root, so changing it changes the backend."""
        text = self.manifest.replace('version = "0.1.0"', f'version = "{version}"')
        text = text.replace('[ui]', f'{page_wants}\n[ui]', 1)
        text = text.replace('abi_version = 1', 'abi_version = 1\nsettings_schema = "settings.schema.json"')
        if cli:
            text = text.replace('session = "none"', 'session = "none"\ncli = true')
        page = (EXAMPLE / 'web/index.html').read_text(encoding='utf-8')
        files = {
            'manifest.toml': text.encode(),
            'settings.json': json.dumps(PAGE_SETTINGS).encode(),
            'web/index.html': page.replace('Hello backend</span>', f'Hello backend {version}</span>').encode(),
            f'backend/lib/{self.library.name}': library or self.library.read_bytes(),
            'backend/settings.schema.json': json.dumps(BACKEND_SETTINGS).encode(),
            'backend/native.txt': native.encode(),
        }
        for schema in (EXAMPLE / 'backend/schemas').iterdir():
            files[f'backend/schemas/{schema.name}'] = schema.read_bytes()
        return files

    def folder(self, path, files):
        if path.exists():
            shutil.rmtree(path)
        for name, body in files.items():
            (path / name).parent.mkdir(parents=True, exist_ok=True)
            (path / name).write_bytes(body)
        return path

    def entry(self, version, *, page_optional=(), cli=False, **changes):
        wants = '\n'.join(f'[[optional]]\nid = "{cap["id"]}"\nversion = "{cap["version"]}"' for cap in page_optional)
        files = self.files(version, cli=cli, page_wants=wants, **changes)
        folder = self.folder(self.scratch / version, files)
        digest = subprocess.check_output([self.checker, '--backend-digest', folder, '--target', self.catalog.target],
                                         text=True).strip()
        package = self.catalog.package(f'{TOOL}-{version}-{digest[:8]}', files)
        actions = [{'name': 'greet', 'title': 'Say hello', 'args_schema': 'schemas/greet.args.json',
                    'result_schema': 'schemas/greet.result.json', 'session': 'none', 'cli': cli}]
        return {'id': TOOL, 'name': 'Hello backend', 'version': version, 'host': '>=2.0.0-alpha.3, <3.0.0',
                'description': 'A page that calls native code in its own package.',
                'optional': list(page_optional), 'backend': {'actions': actions},
                'packages': {self.catalog.target: {**package, 'backend_sha256': digest}}}


def zipped(files):
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, 'w', zipfile.ZIP_DEFLATED) as archive:
        for name, body in files.items():
            archive.writestr(name, body)
    return buffer.getvalue()


def alive(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    return True


class Dashboard:
    def __init__(self, daemon):
        self.daemon = daemon
        self.headers = dashboard_headers()

    def call(self, method, path, data=None, expect=200):
        status, body = curl(f'/api/tools/{TOOL}{path}', dashboard=True, method=method, headers=self.headers, data=data)
        assert status == expect, (method, path, status, body)
        return json.loads(body)

    def view(self):
        return self.call('GET', '')

    def state(self):
        return self.view()['backend']['state']

    def wait(self, state):
        return wait_for(lambda: (view := self.view())['backend']['state'] == state and view)

    def approve(self, **extra):
        view = self.view()
        shown = {'manifest_sha256': view['manifest_sha256']} | view['backend']['approval']
        return self.call('POST', '/backend/approval',
                         {key: shown[key] for key in ('manifest_sha256', 'backend_sha256', 'library_sha256')} | extra)

    def restart(self, expect=200):
        return self.call('POST', '/backend/restart', {'generation': self.view()['backend']['generation']}, expect)

    def plan(self, source, expect_errors=False):
        plan = api('install', self.headers, 'POST', {'kind': 'tool', 'id': TOOL, 'source': source})
        assert bool(plan['errors']) == expect_errors, plan
        return plan

    def confirm(self, plan, body, expect=200):
        return self.job(api(f'plans/{plan["plan_id"]}/confirm', self.headers, 'POST', body, expect=expect), expect)

    def job(self, started, expect=200):
        if expect != 200:
            return started
        def done():
            status, body = curl(f'/api/catalog/jobs/{started["job_id"]}', dashboard=True)
            job = json.loads(body)
            return job if status == 200 and job['status'] != 'running' else None
        job = wait_for(done, timeout=45)
        assert job['status'] == 'completed', job
        return job

    def upload(self, files, query, expect=200):
        import http.client
        connection = http.client.HTTPConnection('127.0.0.1', 25151, timeout=60)
        connection.request('POST', f'/api/tools/import?filename=local.zip{query}', body=zipped(files), headers=self.headers)
        response = connection.getresponse()
        body = json.loads(response.read())
        connection.close()
        assert response.status == expect, (response.status, body)
        return body


def session(dashboard, tool=TOOL):
    """A launch session, exactly as opening the page gets one."""
    status, body = curl(f'/api/tools/{tool}/launch', dashboard=True, method='POST', headers=dashboard.headers, data={})
    assert status == 200, body
    code = json.loads(body)['url'].split('vosu-launch=')[1].split('&')[0]
    status, body = curl('/tools/_host/v1/session', method='POST', headers={'Origin': OVERLAY}, data={'tool': tool, 'code': code})
    assert status == 200, body
    return json.loads(body)['session']


def start(action, token=None, args=None):
    headers = {'Origin': OVERLAY}
    if token:
        headers['X-Vosu-Tool-Session'] = token
    return curl(f'/api/v1/actions/{action}', method='POST', headers=headers, data={'arguments': args or {'name': 'smoke'}})


def greet(dashboard):
    """The backend's answer and its process id."""
    status, body = start(f'{ACTION}?wait=20000', session(dashboard))
    result = json.loads(body)
    assert status == 200 and result['state'] == 'succeeded', (status, body)
    text = result['result']
    assert text.startswith('Hello, smoke!'), result
    return int(text.rstrip('.').split()[-1])


def vosux(daemon, *args):
    return subprocess.run([str(daemon.binary), 'x', *args], env=daemon.environment, cwd=daemon.root,
                          capture_output=True, text=True, timeout=30, check=False)


def catalog_tour(daemon, hello, catalog, browser, evidence):
    first, second = catalog.source('first'), catalog.source('second')
    outsider = catalog.tool('outsider', 'Outsider', optional=[{'id': 'field:vosu.play', 'version': '*'}])
    catalog.publish('first', tools=[hello.entry('0.1.0'), outsider])
    catalog.publish('second', tools=[hello.entry('0.9.0', native='another author')])
    with daemon.run(browser.evidence / 'daemon.log'):
        dashboard = Dashboard(daemon)
        data = daemon.data / 'tool-data' / TOOL
        package = daemon.data / 'tools' / TOOL
        set_sources(dashboard.headers, [first, second])
        api('refresh', dashboard.headers, 'POST')
        dashboard.job(api(f'plans/{api("install", dashboard.headers, "POST", {"kind": "tool", "id": "outsider", "source": first})["plan_id"]}/confirm',
                          dashboard.headers, 'POST', {}))
        curl('/api/tools/outsider/trust', dashboard=True, method='POST', headers=dashboard.headers, data={})

        # One review installs, approves and starts it; the page then calls it.
        browser('install')
        view = dashboard.view()
        assert view['status'] == 'running' and view['trusted'] and view['source'] == 'user', view
        assert view['backend']['approval']['approved'] and view['backend']['approval']['required'], view
        pid = greet(dashboard)
        command = Path(f'/proc/{pid}/cmdline')
        assert not command.exists() or b'plugin-host' in command.read_bytes()
        evidence.append('installed from a local catalog with one review; the page called its backend, in a plugin-host process')

        # Outsiders: one answer, whether or not the action exists.
        other = session(dashboard, 'outsider')
        refused = {start(action, other) for action in (ACTION, f'tool.{TOOL}.missing', 'tool.absent.greet')}
        assert len(refused) == 1 and next(iter(refused))[0] == 403, refused
        assert start(ACTION)[0] == 401, 'an overlay has no session'
        status, body = curl('/api/v1/actions')
        assert status == 200 and 'hello-backend' not in body, body
        status, body = curl('/api/plugins', dashboard=True)
        assert status == 200 and 'hello-backend' not in body, body
        assert curl(f'/api/plugins/tool.{TOOL}/settings', dashboard=True)[0] == 404
        for path in ('backend/native.txt', '../backend/native.txt', 'web/../../backend/native.txt'):
            assert curl(f'/tools/{TOOL}/{path}')[0] != 200, path
        run = vosux(daemon, TOOL, 'greet', '{"name":"CLI"}')
        assert run.returncode != 0 and 'Hello' not in run.stdout, run
        assert TOOL not in vosux(daemon, '--list').stdout
        evidence.append('refused: another tool, an overlay, vosux without cli; nothing listed or served')

        # Both settings stores in one dialog, and apart on disk.
        browser('settings', SECRET)
        status, body = curl(f'/api/tools/{TOOL}/settings', dashboard=True)
        settings = json.loads(body)
        assert SECRET not in body and settings['values'] == {'compact': True}, body
        assert settings['backend']['values'] == {'rate': 5, 'token': ''} and settings['backend']['secrets'] == {'token': True}, body
        status, public = curl(f'/tools/{TOOL}/_settings')
        assert status == 200 and json.loads(public) == {'values': {'compact': True}}, public
        error = dashboard.call('POST', '/settings/backend', [{'uniqueID': 'rate', 'value': 'fast'}], expect=400)
        assert error['code'] == 'invalid_settings', error
        data.mkdir(parents=True, exist_ok=True)
        (data / 'queue.txt').write_text('mine', encoding='utf-8')

        # Only the page changed: no new approval, and no way to leave it out of the review.
        wants = [{'id': 'field:vosu.play', 'version': '*'}]
        catalog.publish('first', tools=[hello.entry('0.2.0', page_optional=wants), outsider])
        api('refresh', dashboard.headers, 'POST')
        browser('page-update')
        assert not alive(pid), 'an update stops the old backend'
        pid = greet(dashboard)
        assert dashboard.view()['version'] == '0.2.0'
        evidence.append('page-only update kept the approval and restarted the backend')

        # Anything in the backend changed: it asks again.
        changed = hello.entry('0.3.0', page_optional=wants, native='two', cli=True)
        catalog.publish('first', tools=[changed, outsider])
        api('refresh', dashboard.headers, 'POST')
        plan = dashboard.plan(first)
        assert plan['adds'][0]['needs_approval'] and plan['adds'][0]['backend']['changed'], plan
        dashboard.confirm(plan, {'approve': []}, expect=400)
        assert alive(pid) and dashboard.view()['version'] == '0.2.0'
        browser('native-update')
        pid = greet(dashboard)
        run = vosux(daemon, TOOL, 'greet', '{"name":"CLI"}')
        assert run.returncode == 0 and 'Hello, CLI!' in run.stdout, run
        assert f'{TOOL} greet' in vosux(daemon, '--list').stdout.splitlines()
        evidence.append('changed backend asked again and was refused without approval; vosux works with cli = true')

        # A crash comes back by itself.
        os.kill(pid, signal.SIGKILL)
        # It still says `running` until vosu has noticed the crash.
        wait_for(lambda: dashboard.view()['backend']['crash_events'] == 1)
        dashboard.wait('running')
        again = greet(dashboard)
        assert again != pid

        # A tampered file is found at the next start, however that happens.
        (package / 'backend/native.txt').write_text('tampered', encoding='utf-8')
        os.kill(again, signal.SIGKILL)
        view = dashboard.wait('failed')
        assert view['status'] == 'blocked' and view['backend']['reason'] == 'backend_changed', view
        assert dashboard.restart()['backend']['state'] == 'failed'
        # Reinstalling the approved backend needs no new approval.
        plan = dashboard.plan(first)
        assert not plan['adds'][0]['needs_approval'], plan
        browser('reinstall')
        greet(dashboard)
        lines = dashboard.call('GET', '/backend/logs')
        assert lines['id'] == TOOL and isinstance(lines['lines'], list), lines
        evidence.append('crash restarted it; a tampered file kept it down until a reinstall without a new approval')

        # Trusting a source needs no approval; taking the trust back stops it.
        source_path = first.replace(':', '%3A').replace('/', '%2F')
        pid = greet(dashboard)
        api(f'sources/{source_path}/trust', dashboard.headers, 'POST', {'trusted': True})
        api(f'sources/{source_path}/trust', dashboard.headers, 'POST', {'trusted': False})
        view = dashboard.view()
        assert view['status'] == 'untrusted' and view['backend']['state'] == 'approval_required', view
        assert not alive(pid)
        dashboard.approve()
        pid = greet(dashboard)
        view = dashboard.call('DELETE', '/backend/approval')
        assert view['backend']['state'] == 'approval_required' and not alive(pid), view
        dashboard.approve()
        curl(f'/api/tools/{TOOL}/disable', dashboard=True, method='POST', headers=dashboard.headers, data={})
        assert dashboard.state() == 'stopped'
        curl(f'/api/tools/{TOOL}/enable', dashboard=True, method='POST', headers=dashboard.headers, data={})
        dashboard.wait('running')
        evidence.append('untrusting the source, revoking the approval and disabling the tool each stopped it')

        # Uninstalled with its data kept, then another source with the same id.
        target = {'kind': 'tool', 'id': TOOL}
        pid = greet(dashboard)
        dashboard.job(api('uninstall', dashboard.headers, 'POST', {**target, 'source': first, 'remove_data': []}))
        assert not alive(pid) and not package.exists() and (data / 'queue.txt').is_file()
        leftovers = api('leftover-data', dashboard.headers)['data']
        assert [item['id'] for item in leftovers] == [TOOL] and len(leftovers[0]['settings']) == 2, leftovers
        api('refresh', dashboard.headers, 'POST')
        plan = dashboard.plan(second)
        question = plan['adds'][0]['backend']['data_owner']
        assert question['from'] == {'kind': 'catalog', 'source': first} and question['secrets'], question
        dashboard.confirm(plan, {'approve': [TOOL]}, expect=400)
        assert not package.exists()
        dashboard.confirm(dashboard.plan(second), {'approve': [TOOL], 'data': {TOOL: 'hand_over'}})
        greet(dashboard)
        assert (data / 'queue.txt').is_file()
        assert json.loads(curl(f'/api/tools/{TOOL}/settings', dashboard=True)[1])['backend']['values']['rate'] == 5
        evidence.append('uninstalled with data kept; another source had to be given it')

        # Uninstalled with everything.
        dashboard.job(api('uninstall', dashboard.headers, 'POST',
                          {**target, 'source': second, 'remove_data': [target], 'remove_settings': [target]}))
        assert not data.exists() and api('leftover-data', dashboard.headers)['data'] == []
        stored = (daemon.config / 'plugins/settings.json').read_text(encoding='utf-8')
        assert SECRET not in stored and f'tool.{TOOL}' not in stored
        owners = json.loads((daemon.config / 'tools/backend-owners.json').read_text(encoding='utf-8'))
        assert owners == {'version': 1, 'owners': {}}, owners

        # A new owner needs no answer. An imported ZIP is local and runs nothing by itself.
        dashboard.upload(hello.files('0.5.0'), '')
        assert dashboard.view()['backend']['state'] == 'approval_required'
        assert dashboard.view()['status'] == 'untrusted'
        browser('approve-local')
        greet(dashboard)
        evidence.append('uninstalled with all data; an imported ZIP ran only after its own review')
    log = (browser.evidence / 'daemon.log').read_text(errors='replace')
    assert SECRET not in log


def development_tour(daemon, folder, hello, browser, evidence):
    """`--tool` with the id of a tool that left data behind."""
    hello.folder(folder, hello.files('0.6.0'))
    data = daemon.data / 'tool-data' / TOOL
    data.mkdir(parents=True)
    (data / 'queue.txt').write_text('old', encoding='utf-8')
    with daemon.run(browser.evidence / 'development.log', '--tool', str(folder)):
        dashboard = Dashboard(daemon)
        view = dashboard.wait('approval_required')
        assert view['source'] == 'dev' and view['backend']['approval']['folder'], view
        view = dashboard.approve(trust_folder=view['backend']['approval']['folder'])
        assert view['status'] == 'blocked' and view['backend']['state'] == 'data_owner', view
        assert view['backend']['data_owner']['from'] is None, view
        error = dashboard.call('POST', '/settings/backend', [{'uniqueID': 'rate', 'value': 2}], expect=409)
        assert error['code'] == 'data_owner', error
        stale = {'choice': 'delete', 'from': {'kind': 'local'}, 'to': {'kind': 'local'}}
        assert dashboard.call('POST', '/backend/data', stale, expect=409)['code'] == 'data_owner_changed'
        browser('delete-data')
        assert not data.exists(), 'the user chose to delete it'
        pid = greet(dashboard)
        (folder / 'backend/native.txt').write_text('rebuilt', encoding='utf-8')
        view = dashboard.restart()
        assert view['backend']['state'] == 'running' and greet(dashboard) != pid, view
    evidence.append('a --tool folder asked about data it found; trusted, it ran a rebuild after a restart')


def replacement_tour(daemon, hello, source, browser, evidence):
    """An official tool, a local build of it, and the way back."""
    daemon.environment['VOSU_TEST_OFFICIAL_CATALOG'] = source
    hello.catalog.publish('official', tools=[hello.entry('0.1.0')])
    broken = hello.scratch / 'broken.zip'
    broken.write_bytes(zipped(hello.files('6.0.0', library=b'\x7fELF is not enough')))
    build = hello.scratch / 'build.zip'
    build.write_bytes(zipped(hello.files('7.0.0', native='mine')))
    with daemon.run(browser.evidence / 'replacement.log'):
        dashboard = Dashboard(daemon)
        status, body = curl('/api/tools', dashboard=True)
        assert status == 200
        if not json.loads(body).get('local_official_builds'):
            evidence.append('SKIPPED local builds: the binary has no local-official-builds')
            return
        set_sources(dashboard.headers, [source])
        api('refresh', dashboard.headers, 'POST')
        plan = dashboard.plan(source)
        assert not plan['adds'][0]['needs_approval'], plan
        dashboard.confirm(plan, {'approve': []})
        view = dashboard.view()
        assert view['source'].startswith('official') and not view['backend']['approval']['required'], view
        pid = greet(dashboard)
        data = daemon.data / 'tool-data' / TOOL
        data.mkdir(parents=True, exist_ok=True)
        (data / 'queue.txt').write_text('mine', encoding='utf-8')
        dashboard.call('POST', '/settings/backend', [{'uniqueID': 'token', 'value': SECRET}])
        assert dashboard.view()['local_build_data']['secrets'] is True
        error = dashboard.upload(hello.files('7.0.0'), '&replace=true&approve=true', expect=409)
        assert error['code'] == 'data_owner' and error['data_owner']['from'] == {'kind': 'catalog', 'source': source}, error
        assert alive(pid) and dashboard.view()['version'] == '0.1.0'

        browser('replace', broken, build)
        view = dashboard.view()
        assert view['source'] == 'user' and view['local_build'] and view['version'] == '7.0.0', view
        owners = daemon.config / 'tools/backend-owners.json'
        assert json.loads(owners.read_text(encoding='utf-8'))['owners'] == {TOOL: {'kind': 'local'}}
        assert (data / 'queue.txt').is_file()
        dashboard.upload(hello.files('7.1.0', native='again'), '&replace=true&approve=true')
        assert dashboard.view()['version'] == '7.1.0' and greet(dashboard)

        browser('catalog-version')
        view = dashboard.view()
        assert view['source'].startswith('official') and 'local_build' not in view and view['version'] == '0.1.0', view
        assert (data / 'queue.txt').is_file() and greet(dashboard)
    evidence.append('a broken local build was undone, a good one took the data over, a second did not ask, '
                    'and the catalog version came back')


class Browser:
    def __init__(self, daemon, args, source):
        self.daemon, self.module, self.source = daemon, args.playwright_module, source
        self.evidence = args.evidence.resolve()

    def __call__(self, phase, *extra):
        self.daemon.browser('tool_backend_browser.mjs', self.module, self.evidence, phase, self.source, *extra)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, default=BINARY)
    parser.add_argument('--library', type=Path, help='built hello-backend library (default: beside the binary)')
    parser.add_argument('--checker', type=Path, help='vosu-package-check (default: beside the binary, in examples/)')
    parser.add_argument('--evidence', type=Path, default=Path(tempfile.gettempdir()) / 'vosu-tools-evidence/backend')
    parser.add_argument('--playwright-module', type=Path,
                        default=Path(os.environ['VOSU_PLAYWRIGHT_MODULE']) if os.environ.get('VOSU_PLAYWRIGHT_MODULE') else None)
    args = parser.parse_args()
    if not args.playwright_module:
        raise SystemExit('--playwright-module (or VOSU_PLAYWRIGHT_MODULE) is required: the browser phase is not optional')
    binary = args.binary.resolve(strict=True)
    library = (args.library or binary.parent / 'libvosu_hello_backend.so').resolve(strict=True)
    checker = (args.checker or binary.parent / 'examples/vosu-package-check').resolve(strict=True)
    args.evidence.mkdir(parents=True, exist_ok=True)
    evidence = []
    with tempfile.TemporaryDirectory(prefix='vosu-backend-smoke-') as temporary, ExitStack() as contexts:
        root = Path(temporary)
        packages = root / 'packages'
        packages.mkdir()
        port = contexts.enter_context(package_server(Quiet, packages))
        host_range, target = facts(binary)
        catalog = Catalog(packages, port, host_range, target)
        hello = Hello(catalog, library, checker, root / 'scratch')
        first, official = catalog.source('first'), catalog.source('official')
        tours = {
            'catalog': (first, lambda d, b: catalog_tour(d, hello, catalog, b, evidence)),
            'development': (first, lambda d, b: development_tour(d, root / 'dev', hello, b, evidence)),
            'replacement': (official, lambda d, b: replacement_tour(d, hello, official, b, evidence)),
        }
        for tour, (source, run) in tours.items():
            home = root / tour
            home.mkdir()
            daemon = Daemon(binary, home)
            daemon.environment['VOSU_CATALOG_TEST_SOCKET'] = f'127.0.0.1:{port}'
            run(daemon, Browser(daemon, args, source))
    (args.evidence / 'smoke.json').write_text(json.dumps(evidence, indent=2) + '\n')
    print('\n'.join(evidence))


if __name__ == '__main__':
    main()
