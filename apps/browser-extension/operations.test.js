import assert from 'node:assert/strict';
import test from 'node:test';
import { runInNewContext } from 'node:vm';
import { captureEvent, createTab, run } from './operations.js';

const sent = (requestId, url) => ({ requestId, type: 'Fetch', wallTime: 0, request: { url, method: 'GET', headers: {} } });

test('a snapshot stops measuring controls after collecting 100 visible entries', async () => {
  const tab = createTab(1);
  let measurements = 0;
  const controls = Array.from({ length: 500 }, (_, index) => ({
    tagName: 'BUTTON',
    getAttribute: () => null,
    getBoundingClientRect: () => {
      measurements++;
      return { width: index < 3 ? 0 : 1, height: 1 };
    },
  }));
  tab.send = async (_, { expression }) => ({
    result: { value: runInNewContext(expression, { document: { querySelectorAll: () => controls } }) },
  });
  const result = await run(tab, 'browser_read', { action: 'snapshot' });
  assert.equal(result.controls.length, 100);
  assert.equal(measurements, 103);
});

test('a failed annotated screenshot keeps the capture error and cleans only its own overlay', async () => {
  const tab = createTab(1);
  const expressions = [];
  tab.send = async (method, args) => {
    if (method === 'Page.captureScreenshot') throw new Error('capture failed');
    expressions.push(args.expression);
    if (expressions.length === 2) throw new Error('document disappeared');
    return { result: {} };
  };
  await assert.rejects(run(tab, 'browser_read', { action: 'screenshot', annotate: true }), /capture failed/);
  assert.equal(expressions.length, 2);
  const overlayId = expressions[0].match(/__cursor_devtools_overlay_[\da-f-]+/)?.[0];
  assert(overlayId);
  assert(expressions[1].includes(overlayId));
});

test('source-map inspection rejects a management URL before running page code', async () => {
  const tab = createTab(1, 'http://127.0.0.1:3010');
  captureEvent(tab, 'Debugger.scriptParsed', { scriptId: '1', url: 'https://example.org/a.js', sourceMapURL: 'http://localhost:3010/map' });
  const commands = [];
  tab.send = async method => { commands.push(method); return { result: { value: { sources: [] } } }; };
  await assert.rejects(run(tab, 'browser_sources', { action: 'original', id: '1' }), /BYOK/);
  assert.deepEqual(commands, []);
});

test('one browser click generates one recorded step', async () => {
  const tab = createTab(1);
  tab.recording = { binding: 'recorder', steps: [] };
  tab.send = async (method, args) => {
    if (method === 'Runtime.evaluate') return { result: { value: { x: 1, y: 1 } } };
    if (method === 'Input.dispatchMouseEvent' && args.type === 'mouseReleased') {
      captureEvent(tab, 'Runtime.bindingCalled', { name: 'recorder', payload: '{"action":"click","selector":"#ok"}' });
    }
  };
  await run(tab, 'browser_act', { steps: [{ action: 'click', selector: '#ok' }] });
  assert.equal(tab.recording.steps.length, 1);
});

test('requests to every website a page talks to are listed, without their secrets', () => {
  const tab = createTab(1);
  captureEvent(tab, 'Network.requestWillBeSent', sent('1', 'https://api.example.org/a?token=x'));
  captureEvent(tab, 'Network.requestWillBeSent', sent('2', 'https://cdn.example.net/b'));
  captureEvent(tab, 'Network.requestWillBeSent', sent('3', 'data:text/plain,hello'));
  assert.deepEqual([...tab.requests.values()].map(request => request.url),
    ['https://api.example.org/a?token=%5Bredacted%5D', 'https://cdn.example.net/b']);
  captureEvent(tab, 'Network.webSocketCreated', { requestId: '4', url: 'wss://live.example.org/s' });
  assert.equal(tab.frames[0].url, 'wss://live.example.org/s');
});

test('scripts are listed whatever site they come from, and unnamed or made-up names are skipped', () => {
  const tab = createTab(1);
  for (const [scriptId, url] of Object.entries({ 1: 'https://cdn.example.net/a.js', 2: '', 3: 'injected.js', 4: 'chrome-extension://abc/x.js' })) {
    captureEvent(tab, 'Debugger.scriptParsed', { scriptId, url });
  }
  assert.deepEqual([...tab.scripts.keys()], ['1']);
});

test('a redirect replaces log eligibility for a reused network request ID', async () => {
  const tab = createTab(1, 'http://127.0.0.1:3010');
  captureEvent(tab, 'Network.requestWillBeSent', sent('1', 'https://example.org/'));
  captureEvent(tab, 'Network.requestWillBeSent', sent('1', 'http://localhost:3010/'));
  await assert.rejects(run(tab, 'browser_network', { action: 'detail', id: '1' }), /no longer in the log/);
});

test('console records bound the size of one event as well as the event count', () => {
  const tab = createTab(1);
  captureEvent(tab, 'Runtime.consoleAPICalled', { type: 'log', args: Array(300).fill({ value: 'x'.repeat(600) }) });
  captureEvent(tab, 'Runtime.exceptionThrown', { exceptionDetails: { text: 'x'.repeat(10_000) } });
  assert.equal(tab.history[0].messages.length, 20);
  assert.equal(tab.history[1].messages[0].length, 500);
});

test('network detail accepts JSON MIME types regardless of case and keeps redacted JSON parseable', async () => {
  const tab = createTab(1);
  captureEvent(tab, 'Network.requestWillBeSent', sent('1', 'https://example.org/'));
  captureEvent(tab, 'Network.responseReceived', { requestId: '1', response: { mimeType: 'Application/JSON' } });
  tab.send = async () => ({ body: JSON.stringify({ token: 'hidden', name: 'visible' }) });
  const result = await run(tab, 'browser_network', { action: 'detail', id: '1' });
  assert.deepEqual(JSON.parse(result.body), { token: '[redacted]', name: 'visible' });
});

test('a failed element inspection releases its debugger object', async () => {
  const tab = createTab(1);
  const released = [];
  tab.send = async (method, args) => {
    if (method === 'DOM.getDocument') return { root: { nodeId: 1 } };
    if (method === 'DOM.querySelector') return { nodeId: 2 };
    if (method === 'DOM.resolveNode') return { object: { objectId: 'ref' } };
    if (method === 'Runtime.releaseObject') { released.push(args.objectId); return; }
    throw new Error('element disappeared');
  };
  await assert.rejects(run(tab, 'browser_element', { selector: '#control' }), /element disappeared/);
  assert.deepEqual(released, ['ref']);
});

test('malformed steps are rejected before a valid prefix changes the page', async () => {
  const tab = createTab(1);
  const commands = [];
  tab.send = async name => { commands.push(name); };
  await assert.rejects(run(tab, 'browser_act', { steps: [{ action: 'key', key: 'Enter' }, null] }), /step/i);
  assert.deepEqual(commands, []);
});

test('a recording that fails to install does not leave its binding enabled', async () => {
  const tab = createTab(1);
  const bindings = new Set();
  tab.send = async (method, args) => {
    if (method === 'Runtime.addBinding') bindings.add(args.name);
    if (method === 'Runtime.removeBinding') bindings.delete(args.name);
    if (method === 'Page.addScriptToEvaluateOnNewDocument') throw new Error('installation failed');
  };
  await assert.rejects(run(tab, 'browser_steps', { action: 'start' }), /installation failed/);
  assert.equal(bindings.size, 0);
});

test('stopping a recording cleans up the binding even when the page navigates', async () => {
  const tab = createTab(1);
  tab.recording = { binding: 'recorder', identifier: 'script', steps: [{ action: 'click', selector: '#ok' }] };
  const commands = [];
  tab.send = async name => {
    commands.push(name);
    if (name === 'Runtime.evaluate') throw new Error('context destroyed');
  };
  const { steps } = await run(tab, 'browser_steps', { action: 'stop' });
  assert.equal(steps.length, 1);
  assert.equal(tab.recording, null);
  assert(commands.includes('Runtime.removeBinding'));
});

test('removed and old stylesheets stop occupying the CSS index', () => {
  const tab = createTab(1);
  for (let i = 0; i < 1001; i++) {
    captureEvent(tab, 'CSS.styleSheetAdded', { header: { styleSheetId: String(i), sourceURL: 'https://example.org/a.css' } });
  }
  assert.equal(tab.styles.size, 1000);
  assert(!tab.styles.has('0'));
  captureEvent(tab, 'CSS.styleSheetRemoved', { styleSheetId: '1000' });
  assert(!tab.styles.has('1000'));
});

test('interception escapes literal wildcard characters and rejects large mocks before enabling', async () => {
  const tab = createTab(1, 'http://127.0.0.1:3010');
  const enabled = [];
  tab.send = async (method, args) => {
    if (method === 'Page.getNavigationHistory') return { entries: [{ url: 'https://example.org/' }], currentIndex: 0 };
    if (method === 'Fetch.enable') enabled.push(args.patterns[0].urlPattern);
  };
  await run(tab, 'browser_intercept', { action: 'set', url: '/a?x=*', mode: 'block' });
  assert.deepEqual(enabled, ['https://example.org/a\\?x=\\*']);
  await assert.rejects(run(tab, 'browser_intercept', { action: 'set', url: '/x', mode: 'mock', body: 'é'.repeat(17_000) }), /32,000 bytes/);
  assert.equal(enabled.length, 1);
});

test('failed interception setup keeps the previous rule', async () => {
  const tab = createTab(1, 'http://127.0.0.1:3010');
  const previous = tab.mock = { url: 'https://example.org/old', mode: 'block' };
  tab.send = async name => {
    if (name === 'Page.getNavigationHistory') return { entries: [{ url: 'https://example.org/' }], currentIndex: 0 };
    throw new Error('cannot enable Fetch');
  };
  await assert.rejects(run(tab, 'browser_intercept', { action: 'set', url: '/new', mode: 'block' }), /cannot enable Fetch/);
  assert.equal(tab.mock, previous);
});

test('network detail does not return a body from a request redirected while being read', async () => {
  const tab = createTab(1, 'http://127.0.0.1:3010');
  captureEvent(tab, 'Network.requestWillBeSent', sent('1', 'https://example.org/'));
  captureEvent(tab, 'Network.responseReceived', { requestId: '1', response: { mimeType: 'application/json' } });
  tab.send = async () => {
    captureEvent(tab, 'Network.requestWillBeSent', sent('1', 'http://localhost:3010/'));
    return { body: '{"data":"different response"}' };
  };
  await assert.rejects(run(tab, 'browser_network', { action: 'detail', id: '1' }), /no longer in the log/);
});
