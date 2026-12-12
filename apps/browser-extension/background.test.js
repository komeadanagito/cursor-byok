//! Exercises extension boundaries without touching a live Chrome profile.
import assert from 'node:assert/strict';
import test from 'node:test';

function event() {
  let listener;
  return { addListener: fn => { listener = fn; }, emit: (...args) => listener?.(...args) };
}

async function fixture(t, id) {
  const origin = 'http://127.0.0.1:3010';
  const discovery = { origin, token: 'a'.repeat(32) };
  const page = { id: 1, url: 'https://example.org/', groupId: 2, active: true };
  const calls = [];
  const detached = [];
  const polls = [];
  const replies = [];
  const session = {};
  const api = {
    storage: { session: { get: async () => session, set: async fields => Object.assign(session, fields) },
      local: { get: async () => ({ browser: 'test' }) } },
    alarms: { get: async () => true, onAlarm: event() },
    runtime: {
      getURL: path => path, onStartup: event(), onInstalled: event(), onMessage: event(),
      sendNativeMessage: async () => discovery,
      connectNative() {
        const onMessage = event();
        return { onMessage, onDisconnect: event(), disconnect() {},
          postMessage: () => queueMicrotask(() => onMessage.emit(discovery)) };
      },
    },
    tabs: { get: async () => page, query: async () => [page], onUpdated: event(), onRemoved: event(),
      ungroup: async () => { page.groupId = -1; } },
    tabGroups: { query: async () => [{ id: 2 }], onUpdated: event(), onRemoved: event() },
    debugger: {
      onDetach: event(), onEvent: event(), attach: async () => {},
      detach: async target => { detached.push(target.tabId); },
      sendCommand: async (_target, method) => { calls.push(method); return {}; },
    },
  };
  t.mock.method(globalThis, 'fetch', async (url, options) => {
    if (url.includes('/enter?')) return new Response(null, { status: 204 });
    if (url.endsWith('/reply')) {
      replies.shift()?.(JSON.parse(options.body));
      return new Response(null, { status: 204 });
    }
    return new Promise(resolve => polls.push(resolve));
  });
  const original = globalThis.chrome;
  globalThis.chrome = api;
  t.after(() => { globalThis.chrome = original; });
  await import('./background.js?' + id);
  const popup = (type, tabId) => new Promise(resolve => api.runtime.onMessage.emit({ type, tabId }, { url: 'popup.html' }, resolve));
  const send = (method, args, ttl = 1_000) => {
    assert(polls.length, 'extension has begun polling');
    const result = new Promise(resolve => replies.push(resolve));
    polls.shift()(Response.json({ id: 'test', method, arguments: args, expires_ms: Date.now() + ttl }));
    return result;
  };
  return { api, page, calls, detached, popup, send, session, origin };
}

test('a tab that fails debugger initialization is detached', { timeout: 1500 }, async t => {
  const f = await fixture(t, 'attach-failure');
  f.api.debugger.sendCommand = async () => { throw new Error('cannot enable domain'); };
  await f.popup('status');
  const reply = await f.send('browser_read', { action: 'snapshot' });
  assert(reply.error);
  assert(f.detached.includes(1));
});

test('a tab closed after being unshared no longer occupies session storage', { timeout: 1500 }, async t => {
  const f = await fixture(t, 'removed');
  await f.popup('status');
  await f.popup('unshare', 1);
  assert.deepEqual(f.session.withheld, [1]);
  f.api.tabs.onRemoved.emit(1);
  await f.popup('status');
  assert.deepEqual(f.session.withheld, []);
});

test('an overdue CDP operation releases the poll loop and detaches the tab', { timeout: 1500 }, async t => {
  const f = await fixture(t, 'deadline');
  const sendCommand = f.api.debugger.sendCommand;
  f.api.debugger.sendCommand = (...args) => args[1] === 'Runtime.evaluate' ? new Promise(() => {}) : sendCommand(...args);
  await f.popup('status');
  const reply = await f.send('browser_read', { action: 'evaluate', expression: '42' }, 60);
  assert.match(reply.error, /expired/i);
  assert.deepEqual(f.detached, [1]);
  await new Promise(resolve => setImmediate(resolve));
  const next = await f.send('browser_nav', { action: 'list' });
  assert.equal(next.result[0].id, 1);
});

test('browser history cannot navigate a controlled tab to a management page', { timeout: 1500 }, async t => {
  const f = await fixture(t, 'protected-history');
  const sendCommand = f.api.debugger.sendCommand;
  f.api.debugger.sendCommand = (...args) => args[1] === 'Page.getNavigationHistory'
    ? Promise.resolve({ currentIndex: 1, entries: [{ id: 1, url: 'http://localhost:3010/settings' }, { id: 2, url: f.page.url }] })
    : sendCommand(...args);
  await f.popup('status');
  const reply = await f.send('browser_nav', { action: 'back' });
  assert.match(reply.error, /BYOK/);
  assert(!f.calls.includes('Page.navigateToHistoryEntry'));
});

test('a committed protected top-level frame is released without waiting for another tool call', { timeout: 1500 }, async t => {
  const f = await fixture(t, 'protected-frame');
  await f.popup('status');
  f.api.debugger.onEvent.emit({ tabId: 1 }, 'Page.frameNavigated', { frame: { url: 'http://localhost:3010/settings' } });
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(f.detached, [1]);
  const reply = await f.send('browser_read', { action: 'snapshot' });
  assert.match(reply.error, /No page is in use/);
  assert(!f.calls.includes('Runtime.evaluate'));
});

test('Chrome cancel revokes the tab even if leaving the group fails', { timeout: 1500 }, async t => {
  const f = await fixture(t, 'cancel');
  f.api.tabs.ungroup = async () => { throw new Error('group update failed'); };
  await f.popup('status');
  f.api.debugger.onDetach.emit({ tabId: 1 }, 'canceled_by_user');
  await new Promise(resolve => setImmediate(resolve));
  const state = await f.popup('status', 1);
  assert.equal(state.shared, false);
  assert.deepEqual(f.session.withheld, [1]);
  const reply = await f.send('browser_nav', { action: 'select', tabId: 1 });
  assert.match(reply.error, /took this page out/);
});

test('native host disconnects without a response and can be rediscovered', { timeout: 1500 }, async t => {
  const f = await fixture(t, 'native-disconnect');
  const connect = f.api.runtime.connectNative;
  let released = false;
  f.api.runtime.connectNative = () => {
    const onDisconnect = event();
    return { onDisconnect, onMessage: event(), disconnect() { released = true; },
      postMessage: () => queueMicrotask(() => onDisconnect.emit()) };
  };
  const offline = await f.popup('status');
  assert.equal(offline.connected, false);
  assert(released);
  f.api.runtime.connectNative = connect;
  assert.equal((await f.popup('status')).connected, true);
});
