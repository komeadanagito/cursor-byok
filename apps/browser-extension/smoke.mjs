//! Exercises the unpacked extension in a fresh Chrome profile against local pages.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { chmod, mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const chromePath = process.env.CHROME_EXECUTABLE;
assert(chromePath, 'Set CHROME_EXECUTABLE to an installed Chrome binary');
const root = await mkdtemp(join(tmpdir(), 'cursor-devtools-smoke-'));
let token = 'a'.repeat(32);
let busy = false;
let listener;
let reply;
let nextId = 0;

const fixture = `<!doctype html><title>First site</title><button id="test">Run</button><output id="out"></output><a id="away" href="/away">Away</a><a id="tab" target="_blank" href="/second">New tab</a>
<script>document.querySelector("#test").onclick=async()=>{const r=await fetch("/api/demo");document.querySelector("#out").textContent=(await r.json()).ready?"Done":"Error";}</script>`;
const first = createServer((req, res) => {
  if (req.url === '/api/demo') return res.writeHead(200, { 'Content-Type': 'application/json' }).end('{"ready":true,"token":"secret"}');
  if (req.url === '/away') return res.writeHead(302, { Location: sites.second }).end();
  if (req.url === '/login') return res.writeHead(302, { 'Set-Cookie': 'login=yes; HttpOnly; Path=/', Location: '/' }).end();
  const title = req.url === '/second' ? '<!doctype html><title>Opened by the page</title>' : fixture;
  res.writeHead(200, { 'Content-Type': 'text/html' }).end(title + `<p id="who">${/login=yes/.test(req.headers.cookie ?? '') ? 'signed in' : 'signed out'}</p>`);
});
const second = createServer((req, res) => res.writeHead(200, { 'Content-Type': 'text/html' }).end('<!doctype html><title>Second site</title>'));
const bridge = createServer(async (req, res) => {
  if (req.headers.authorization !== `Bearer ${token}`) return res.writeHead(401).end();
  // Asked of the real BYOK, what is not exactly this is refused before the token is looked at.
  assert.equal(req.headers['sec-fetch-site'], 'none');
  const { pathname, searchParams } = new URL(req.url, 'http://byok');
  if (searchParams.get('take') === 'true') busy = false;
  if (busy && !pathname.endsWith('/reply')) return res.writeHead(409).end();
  if (pathname.endsWith('/enter')) return res.writeHead(204).end();
  if (pathname.endsWith('/next')) {
    listener = res;
    res.once('close', () => { if (listener === res) listener = null; });
    return;
  }
  const parts = [];
  for await (const part of req) parts.push(part);
  const data = JSON.parse(Buffer.concat(parts));
  res.writeHead(204).end();
  reply?.(data);
});
const listen = server => new Promise(resolve => server.listen(0, '127.0.0.1', () => resolve(server.address().port)));
const [firstPort, secondPort, bridgePort] = await Promise.all([first, second, bridge].map(listen));
const sites = { first: `http://127.0.0.1:${firstPort}`, second: `http://localhost:${secondPort}`, byok: `http://127.0.0.1:${bridgePort}` };

/** Stands in for BYOK's own program, which Chrome starts to ask where BYOK is. */
const place = join(root, 'place.json');
const announce = value => writeFile(place, JSON.stringify(value));
const program = join(root, 'host.mjs');
await writeFile(program, `#!${process.execPath}
import { readFileSync, writeSync } from 'node:fs';
const reply = readFileSync(${JSON.stringify(place)});
const length = Buffer.alloc(4);
length.writeUInt32LE(reply.length);
process.stdin.once('data', () => { writeSync(1, Buffer.concat([length, reply])); process.exit(); });
`);
await chmod(program, 0o755);
await mkdir(join(root, 'NativeMessagingHosts'));
await writeFile(join(root, 'NativeMessagingHosts', 'dev.cursor_byok.browser.json'), JSON.stringify({
  name: 'dev.cursor_byok.browser', description: 'smoke', path: program, type: 'stdio',
  allowed_origins: ['chrome-extension://hpeognnpkjjcacmfpofnegampmnmhmno/'],
}));
const isOpen = () => announce({ origin: sites.byok, token });

const wait = ms => new Promise(resolve => setTimeout(resolve, ms));
async function until(what, check) {
  for (let i = 0; i < 100; i++) {
    const value = await check();
    if (value) return value;
    await wait(100);
  }
  assert.fail(`Timed out waiting until ${what}`);
}

async function startChrome() {
  const chrome = spawn(chromePath, ['--headless=new', `--user-data-dir=${root}`, '--remote-debugging-pipe',
    '--enable-unsafe-extension-debugging', '--disable-background-networking', '--no-first-run', '--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE localhost, EXCLUDE 127.0.0.1', 'about:blank'],
  { stdio: ['ignore', 'ignore', 'inherit', 'pipe', 'pipe'] });
  const pending = new Map();
  let wire = '';
  let seq = 0;
  chrome.stdio[4].setEncoding('utf8');
  chrome.stdio[4].on('data', chunk => {
    wire += chunk;
    while (wire.includes('\0')) {
      const delimiter = wire.indexOf('\0');
      const response = JSON.parse(wire.slice(0, delimiter));
      wire = wire.slice(delimiter + 1);
      if (response.id) pending.get(response.id)?.(response);
    }
  });
  const cdp = (method, params = {}, sessionId) => {
    const id = ++seq;
    chrome.stdio[3].write(JSON.stringify({ id, method, params, sessionId }) + '\0');
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(`CDP ${method} timed out`)), 12_000);
      pending.set(id, response => {
        clearTimeout(timer);
        pending.delete(id);
        if (response.error) reject(new Error(`${method}: ${response.error.message}`));
        else resolve(response.result);
      });
    });
  };
  const { id } = await cdp('Extensions.loadUnpacked', { path: fileURLToPath(new URL('.', import.meta.url)) });
  const { targetId } = await cdp('Target.createTarget', { url: `chrome-extension://${id}/popup.html` });
  const { sessionId } = await cdp('Target.attachToTarget', { targetId, flatten: true });
  await wait(500);
  /** Runs in the extension's popup, opened as a page. */
  const popup = async expression => {
    const response = await cdp('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true }, sessionId);
    assert(!response.exceptionDetails, JSON.stringify(response.exceptionDetails));
    return response.result.value;
  };
  return { cdp, popup, id, stop: async () => {
    const closed = new Promise(resolve => chrome.once('close', resolve));
    await cdp('Browser.close').catch(() => chrome.kill());
    await closed;
  } };
}

async function desktop(method, arguments_) {
  await until(`Chrome polls for ${method}`, () => listener);
  const id = String(++nextId);
  const result = new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(`Tool ${method} timed out`)), 12_000);
    reply = response => {
      clearTimeout(timer);
      assert.equal(response.id, id);
      if (response.error) reject(new Error(response.error));
      else resolve(response.result);
    };
  });
  listener.writeHead(200, { 'Content-Type': 'application/json' }).end(JSON.stringify({ id, method, arguments: arguments_, expires_ms: Date.now() + 15_000 }));
  listener = null;
  return result;
}
const evaluate = expression => desktop('browser_read', { action: 'evaluate', expression });
const shows = title => until(`the page is "${title}"`, async () => await evaluate('document.readyState === "complete" && document.title').catch(() => '') === title);
const list = () => desktop('browser_nav', { action: 'list' });

await announce({ closed: true });
let browser = await startChrome();
try {
  const groups = () => browser.popup('chrome.tabGroups.query({}).then(all => all.map(({ id, title, color }) => ({ id, title, color })))');
  const tabOf = url => browser.popup(`chrome.tabs.query({}).then(all => all.find(tab => tab.url.startsWith(${JSON.stringify(url)})))`);

  const status = (type = 'status') => browser.popup(`chrome.runtime.sendMessage({type:'${type}'})`);
  // While BYOK is closed there is nothing to do but to say so.
  const closed = await status();
  assert(/没有打开/.test(closed.error), JSON.stringify(closed));

  // Nothing is paired: once BYOK is open, Grok Build opens a website by itself, in the blue group.
  await isOpen();
  const entered = await status();
  assert(entered.connected && !entered.error, JSON.stringify(entered));
  assert.deepEqual(await list(), []);
  await assert.rejects(evaluate('1'), /No page is in use/);
  const { tabId } = await desktop('browser_nav', { action: 'open', url: `${sites.first}/login` });
  await shows('First site');
  const [group] = await groups();
  assert.deepEqual([group.title, group.color], ['Grok Build', 'blue']);
  assert.deepEqual((await list()).map(tab => [tab.id, tab.inGroup, tab.selected]), [[tabId, true, true]]);

  // The profile's own cookies, also those no page script can read.
  assert.equal(await evaluate('document.querySelector("#who").textContent'), 'signed in');
  assert.equal(await evaluate('document.cookie'), '');
  const { cookies } = await desktop('browser_storage', {});
  assert.deepEqual(cookies.map(cookie => [cookie.name, cookie.httpOnly, cookie.value]), [['login', true, undefined]]);

  const shot = await desktop('browser_read', { action: 'screenshot', annotate: true });
  assert(shot.png.startsWith('iVBORw0KGgo'));
  await desktop('browser_act', { steps: [{ action: 'click', selector: '#test' }] });
  await until('the button did its work', async () => await evaluate('document.querySelector("#out").textContent') === 'Done');
  const request = (await desktop('browser_network', { action: 'list' })).find(entry => entry.url.endsWith('/api/demo'));
  assert(request);
  assert.equal(JSON.parse((await desktop('browser_network', { action: 'detail', id: request.id })).body).token, '[redacted]');
  assert((await desktop('browser_memory', { action: 'usage' })).usedSize > 0);
  assert((await desktop('browser_memory', { action: 'snapshot' })).totalSize > 0);
  assert.equal(typeof (await desktop('browser_memory', { action: 'compare' })).change.usedSize, 'number');
  assert(Array.isArray((await desktop('browser_performance', { action: 'vitals' })).longAnimationFrames));
  await desktop('browser_performance', { action: 'start' });
  await desktop('browser_act', { steps: [{ action: 'click', selector: '#test' }] });
  await evaluate('document.querySelector("#test").getBoundingClientRect().width');
  assert((await desktop('browser_performance', { action: 'stop' })).events.length > 0);
  await desktop('browser_coverage', { action: 'start' });
  assert(Array.isArray(await desktop('browser_coverage', { action: 'stop' })));
  assert((await desktop('browser_element', { selector: '#test' })).model.width > 0);
  await desktop('browser_intercept', { action: 'set', url: '/api/demo', mode: 'mock', body: 'mocked' });
  assert.equal(await evaluate('fetch("/api/demo").then(r => r.text())'), 'mocked');
  await desktop('browser_intercept', { action: 'clear' });
  await desktop('browser_steps', { action: 'start' });
  await desktop('browser_act', { steps: [{ action: 'click', selector: '#test' }] });
  assert((await desktop('browser_steps', { action: 'stop' })).steps.length >= 1);
  assert((await desktop('browser_steps', { action: 'replay' })).completed >= 1);

  // From one site to another, by link and by address, without losing the page.
  await desktop('browser_act', { steps: [{ action: 'click', selector: '#away' }] });
  await shows('Second site');
  await desktop('browser_nav', { action: 'navigate', url: sites.first });
  await shows('First site');
  await desktop('browser_nav', { action: 'back' });
  await shows('Second site');
  assert.equal((await desktop('browser_history', { kind: 'page' })).length >= 4, true);
  await assert.rejects(desktop('browser_nav', { action: 'navigate', url: 'file:///etc/hosts' }), /http/);
  await assert.rejects(desktop('browser_nav', { action: 'navigate', url: sites.byok }), /BYOK/);
  await assert.rejects(desktop('browser_nav', { action: 'open', url: sites.byok.replace('127.0.0.1', 'localhost') }), /BYOK/);

  // A tab the page opens joins the group by itself.
  await desktop('browser_nav', { action: 'navigate', url: sites.first });
  await shows('First site');
  await desktop('browser_act', { steps: [{ action: 'click', selector: '#tab' }] });
  const opened = await until('the new tab is listed', async () => (await list()).find(tab => tab.url.endsWith('/second')));
  await desktop('browser_nav', { action: 'select', tabId: opened.id });
  await shows('Opened by the page');
  await desktop('browser_nav', { action: 'close', tabId: opened.id });
  await until('the new tab is gone', async () => (await list()).length === 1);

  // A page the user has open is listed, and joins the group once Grok Build selects it.
  await browser.cdp('Target.createTarget', { url: `${sites.second}/mine` });
  const mine = await until('the tab exists', () => tabOf(`${sites.second}/mine`));
  const listed = async () => (await list()).find(tab => tab.id === mine.id);
  assert.equal((await listed()).inGroup, false);
  await assert.rejects(desktop('browser_nav', { action: 'close', tabId: mine.id }), /in the Grok Build group/);
  await desktop('browser_nav', { action: 'select', tabId: mine.id });
  await shows('Second site');
  const { inGroup, selected } = await listed();
  assert(inGroup && selected);
  assert.equal((await groups()).length, 1);

  // Moving it within the group leaves it there; taken out, it is the user's again.
  await browser.popup(`chrome.tabs.ungroup(${mine.id}).then(() => chrome.tabs.group({tabIds:[${mine.id}],groupId:${group.id}}))`);
  await desktop('browser_nav', { action: 'select', tabId: mine.id });
  await shows('Second site');
  await browser.popup(`chrome.tabs.ungroup(${mine.id})`);
  await until('the tab is out of the group', async () => !(await listed()).inGroup);
  await assert.rejects(desktop('browser_nav', { action: 'select', tabId: mine.id }), /took this page out/);
  await browser.popup(`chrome.tabs.group({tabIds:[${mine.id}],groupId:${group.id}})`);
  await until('the tab is back', async () => (await listed()).inGroup);
  await browser.popup(`chrome.runtime.sendMessage({type:'unshare',tabId:${mine.id}})`);
  await assert.rejects(desktop('browser_nav', { action: 'select', tabId: mine.id }), /took this page out/);
  const shared = await browser.popup(`chrome.runtime.sendMessage({type:'share',tabId:${mine.id}})`);
  assert(shared.shared && !shared.error, JSON.stringify(shared));
  await browser.popup(`chrome.tabs.ungroup(${mine.id})`);

  // BYOK itself is open in a tab of the user's: neither listed nor taken.
  await browser.cdp('Target.createTarget', { url: `${sites.byok}/settings` });
  const byok = await until('the BYOK tab exists', () => tabOf(`${sites.byok}/settings`));
  assert(!(await list()).some(tab => tab.id === byok.id));
  await assert.rejects(desktop('browser_nav', { action: 'select', tabId: byok.id }), /不能交给 Grok Build/);

  // Killing the service worker loses its memory, not the group or what the user took back.
  const { targetInfos } = await browser.cdp('Target.getTargets');
  const worker = targetInfos.find(target => target.type === 'service_worker' && target.url.includes(browser.id));
  await browser.cdp('Target.closeTarget', { targetId: worker.targetId });
  await wait(500);
  listener = null;
  const revived = await status();
  assert(revived.connected && !revived.error, JSON.stringify(revived));
  await desktop('browser_nav', { action: 'select', tabId });
  await shows('First site');
  await assert.rejects(desktop('browser_nav', { action: 'select', tabId: mine.id }), /took this page out/);

  // Nor does quitting Chrome: it connects again, and opens a page, with nobody's help.
  await browser.stop();
  listener = null;
  browser = await startChrome();
  const { tabId: again } = await desktop('browser_nav', { action: 'open', url: sites.first });
  await shows('First site');
  assert((await list()).some(tab => tab.id === again));

  // BYOK starts anew, with another token: Chrome finds it without being told.
  token = 'b'.repeat(32);
  await isOpen();
  listener?.writeHead(204).end();
  listener = null;
  await shows('First site');

  // Another browser is in use: this one lets go of its tabs until it is turned to.
  busy = true;
  listener?.writeHead(204).end();
  listener = null;
  const waiting = await until('the other browser is noticed', async () => {
    const now = await status();
    return now.elsewhere && now;
  });
  assert.deepEqual([waiting.connected, waiting.count], [false, 0]);
  const taken = await status('take');
  assert(taken.connected && !taken.elsewhere, JSON.stringify(taken));
  await shows('First site');
  if (process.env.BYOK_DEMO_URL) {
    const { targetId: view } = await browser.cdp('Target.createTarget', { url: process.env.BYOK_DEMO_URL });
    const { sessionId: viewSession } = await browser.cdp('Target.attachToTarget', { targetId: view, flatten: true });
    await until('the call timeline and its filters are drawn', async () => (await browser.cdp('Runtime.evaluate', {
      expression: 'Boolean(document.querySelector("canvas") && document.querySelectorAll("button[aria-haspopup=listbox]").length >= 3)', returnByValue: true }, viewSession)).result.value);
    const demo = await browser.cdp('Page.captureScreenshot', { format: 'png' }, viewSession);
    if (process.env.BYOK_DEMO_SHOT) await writeFile(process.env.BYOK_DEMO_SHOT, Buffer.from(demo.data, 'base64'));
    console.log('Desktop demo rendered the context timeline and all three filters.');
  }
  console.log('Chrome smoke passed: connected by itself, pages taken into the blue group, every website, cookies, clicks, network and redaction, memory, recording, BYOK kept out.');
} finally {
  await browser.stop().catch(() => {});
  for (const server of [first, second, bridge]) { server.closeAllConnections(); server.close(); }
  await rm(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 150 });
}
