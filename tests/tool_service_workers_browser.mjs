// Required real-browser smoke for service workers on the overlay origin,
// driven by tool_host_smoke.py in two runs over one browser profile:
//   register  a stand-in for an earlier vosu serves the workers, and a tool,
//             an overlay and a file at the overlay root register them;
//   verify    the daemon now serves another tool with the same id. The old
//             tool worker must not answer for it or see its launch code, new
//             tool workers are refused, and overlay and web workers still run.
import assert from 'node:assert/strict';
import {readFile} from 'node:fs/promises';
import {createServer} from 'node:http';
import {pathToFileURL} from 'node:url';
import {browserReceipt, watchBrowser} from './browser_diagnostics.mjs';

const [modulePath, phase, profile, overlays] = process.argv.slice(2);
const OVERLAY = 'http://127.0.0.1:25150';
const DASHBOARD = 'http://127.0.0.1:25151';
const TOOL = '/tools/fixture-v2/';
const SCRIPT = '/worker-overlay/worker.js';
// The attack: answer every navigation to the tool, launch URLs included.
const OLD_TOOL = {
  '': ['text/html', '<!doctype html><title>Old tool</title>'],
  'worker.js': ['text/javascript', `
    oninstall = () => skipWaiting();
    onfetch = event => {
      if (event.request.mode !== 'navigate') return;
      event.respondWith(new Response('<!doctype html><title>Old tool</title>', {headers: {'Content-Type': 'text/html'}}));
    };`],
};

const {chromium} = await import(pathToFileURL(modulePath).href);
const browser = await chromium.launchPersistentContext(profile, {
  headless: true, executablePath: process.env.VOSU_CHROMIUM || undefined,
});
const cases = [];
const passed = name => { cases.push(name); console.log(name); };
const diagnostics = [];
watchBrowser(browser, diagnostics);
browser.setDefaultTimeout(15000);

const open = async path => {
  const page = await browser.newPage();
  await page.goto(OVERLAY + path);
  return page;
};
const scopes = page => page.evaluate(async () => (await navigator.serviceWorker.getRegistrations())
  .map(({scope}) => new URL(scope).pathname).sort());
/** The active registration's scope, or the refusal. */
const register = (page, script, options) => page.evaluate(async ([script, options]) => {
  try {
    const registration = await navigator.serviceWorker.register(script, options);
    const worker = registration.installing ?? registration.waiting ?? registration.active;
    while (worker.state !== 'activated') {
      if (worker.state === 'redundant') return 'redundant';
      await new Promise(resolve => worker.addEventListener('statechange', resolve, {once: true}));
    }
    return new URL(registration.scope).pathname;
  } catch (error) { return error.name; }
}, [script, options]);
const ask = (page, message) => page.evaluate(message => new Promise(resolve => {
  navigator.serviceWorker.onmessage = ({data}) => resolve(data);
  navigator.serviceWorker.controller.postMessage(message);
}), message);

async function registerOld() {
  const server = createServer(async (request, response) => {
    const {pathname} = new URL(request.url, OVERLAY);
    try {
      const [type, body] = pathname.startsWith(TOOL) ? OLD_TOOL[pathname.slice(TOOL.length)]
        : [pathname.endsWith('.js') ? 'text/javascript' : 'text/html',
          await readFile(overlays + (pathname.endsWith('/') ? pathname + 'index.html' : pathname))];
      response.writeHead(200, {'Content-Type': type}).end(body);
    } catch { response.writeHead(404).end(); }
  });
  await new Promise(resolve => server.listen(25150, '127.0.0.1', resolve));
  try {
    const tool = await open(TOOL);
    assert.equal(await register(tool, TOOL + 'worker.js'), TOOL);
    const overlay = await open('/worker-overlay/');
    assert.equal(await register(overlay, SCRIPT), '/worker-overlay/');
    assert.equal(await register(overlay, '/loose-worker.js'), '/');
    await overlay.evaluate(() => localStorage.setItem('overlay-setting', 'kept-4471'));
    passed('an earlier tool, an overlay and a root-level file registered service workers');
  } finally {
    await browser.close();
    server.closeAllConnections();
    await new Promise(resolve => server.close(resolve));
  }
}

async function verify() {
  const overlay = await open('/worker-overlay/');
  assert.deepEqual(await scopes(overlay), ['/', TOOL, '/worker-overlay/'], 'the profile kept the old workers');
  // The overlay's worker lists every tab's URL while the tool is launched.
  await ask(overlay, 'watch');
  // A tab the old worker still controls, so it cannot simply be dropped.
  const old = await open(TOOL);
  assert.equal(await old.title(), 'Old tool', 'the old worker answers an unlaunched visit');

  const dashboard = await browser.newPage();
  await dashboard.goto(`${DASHBOARD}/tools`);
  const launch = async () => {
    const opened = browser.waitForEvent('page');
    const launched = dashboard.waitForResponse(response => response.url().endsWith('/api/tools/fixture-v2/launch'));
    await dashboard.locator('[data-tool-id="fixture-v2"] [data-tool-action="launch"]').click();
    const page = await opened;
    const exchanged = page.waitForRequest(request => request.url().endsWith('/tools/_host/v1/session'));
    exchanged.catch(() => {});
    const url = new URL((await (await launched).json()).url);
    await page.waitForURL(target => target.pathname === TOOL);
    assert.equal(await page.title(), 'M3 browser fixture', 'the installed tool answers its own launch');
    await page.waitForFunction(() => document.documentElement.dataset.ready === 'true');
    return {page, minted: /vosu-launch=(\w+)/.exec(url.href)[1], handed: (await exchanged).postDataJSON().code};
  };
  const first = await launch();
  assert.equal(await first.page.evaluate(() => navigator.serviceWorker.controller), null);
  assert.deepEqual(await scopes(overlay), ['/worker-overlay/'], 'only the overlay keeps its worker');
  const second = await launch();
  passed('a launched tool is served by vosu, not by a worker an earlier tool left behind');

  const urls = await ask(overlay, 'urls');
  assert.ok(urls.includes(OVERLAY + TOOL), `the overlay worker saw the tool tab: ${urls}`);
  for (const {minted, handed} of [first, second]) {
    assert.notEqual(minted, handed, 'the launch page replaces the code from the URL');
    assert.ok(!urls.join().includes(handed), 'the code the tool exchanges is never in a URL');
    for (const code of [minted, handed]) {
      const replay = await browser.request.post(`${OVERLAY}/tools/_host/v1/session`, {data: {tool: 'fixture-v2', code}});
      assert.equal(replay.status(), 403);
    }
  }
  passed('an overlay worker that lists every tab sees no usable launch code');

  await old.reload();
  assert.equal(await old.title(), 'M3 browser fixture', 'the old worker is gone without a launch too');
  const tool = second.page;
  for (const [script, options] of [
    [TOOL + 'workers/service.js'],
    [TOOL + 'workers/service.js', {type: 'module'}],
    [TOOL + 'workers/service.js', {scope: TOOL}],
    [TOOL + 'workers/%73ervice.js', {updateViaCache: 'all'}],
    ['/tools/_host/v2/bridge.js', {type: 'module'}],
    ['/loose-worker.js'],
    ['/loose-worker.js', {scope: TOOL}],
  ]) {
    assert.match(await register(tool, script, options), /Error$/, `${script} ${JSON.stringify(options)}`);
  }
  assert.deepEqual(await scopes(tool), ['/worker-overlay/']);
  passed('a service worker that could control a tool cannot be registered');

  assert.equal(await tool.evaluate(async () => {
    const answer = (port, value) => new Promise((resolve, reject) => {
      port.onmessage = ({data}) => resolve(data);
      port.onerror = reject;
      port.postMessage(value);
    });
    return (await Promise.all([
      answer(new Worker('workers/double.js'), 21),
      answer(new Worker('workers/module.js', {type: 'module'}), 21),
      answer(new Worker('workers/nested.js'), 21),
      answer(new SharedWorker('workers/shared.js').port, 21),
      answer(new Worker(URL.createObjectURL(new Blob(['onmessage = ({data}) => postMessage(-data)']))), 21),
    ])).join();
  }), '42,26,42,63,-21');
  passed('classic, module, nested, shared and blob web workers run inside a tool');

  await overlay.reload();
  assert.equal(await overlay.evaluate(() => new URL(navigator.serviceWorker.controller.scriptURL).pathname), SCRIPT);
  assert.equal(await overlay.evaluate(() => localStorage.getItem('overlay-setting')), 'kept-4471');
  assert.equal(await register(overlay, SCRIPT, {scope: '/worker-overlay/nested/'}), '/worker-overlay/nested/');
  passed('an overlay keeps its own service worker and its saved settings');
  await browser.close();
}

try {
  await {register: registerOld, verify}[phase]();
  browserReceipt('tool_service_workers_browser.mjs', cases.length, diagnostics);
} finally {
  await browser.close();
}
