//! Keeps the connection to BYOK on this computer and Chrome's debugger on the tabs of the Grok Build group.

import { connectionOf, isWeb, safeUrl, webUrl } from './policy.js';
import { addToGroup, groupedTabs, newGroupedTab, openTabs } from './group.js';
import { append, captureEvent, createTab, currentEntry, onPausedRequest, run, vitalsScript } from './operations.js';

/** BYOK registers itself with Chrome under this name, for this extension alone. */
const HOST = 'dev.cursor_byok.browser';
const NO_TAB = 'No page is in use. Open one with browser_nav open, or list the open pages and select one.';

const tabs = new Map();
/** Tabs being let go of; dragging one within the group takes it out and puts it back. */
const leaving = new Map();
/** Tabs the user took out of the group; only they put them back. */
const withheld = new Set();
const rejoining = new Set();
const blocked = new Set();
let active;
let connection;
let polling;
/** Settles once BYOK let this browser in, or did not. */
let entering;
let lastError;
let reconciliation = Promise.resolve();
let savingWithheld = Promise.resolve();
/** Whether another browser is the one Grok Build uses. */
let elsewhere = false;

const restored = Promise.all([chrome.storage.session.get('withheld'), chrome.storage.local.get('browser')]).then(async ([session, local]) => {
  for (const id of session.withheld ?? []) withheld.add(id);
  if (local.browser) return local.browser;
  const browser = crypto.randomUUID();
  await chrome.storage.local.set({ browser });
  return browser;
});

const inBackground = work => void work().catch(error => { lastError = error.message; });

async function wake() {
  await restored;
  if (!polling) connect();
  await entering;
  await reconcile();
}

chrome.runtime.onMessage.addListener((message, sender, respond) => {
  if (sender.url !== chrome.runtime.getURL('popup.html')) return false;
  handlePopup(message).then(respond, error => respond({ error: error.message }));
  return true;
});

async function handlePopup({ type, tabId }) {
  await restored;
  if (type === 'take') {
    polling?.abort();
    connection = undefined;
    for (const id of tabs.keys()) letGo(id);
    await connect(true);
  } else await wake();
  if (type === 'share') {
    await adopt(tabId, connection?.signal, true);
  }
  if (type === 'unshare') {
    await withhold(tabId);
    await chrome.tabs.ungroup(tabId);
  }
  if (type !== 'status') await reconcile();
  return { connected: Boolean(connection), elsewhere, shared: tabs.has(tabId), count: tabs.size, error: connection ? undefined : lastError };
}

/** The connection lives on by itself after `entering`. */
function connect(take = false) {
  const controller = new AbortController();
  polling = controller;
  entering = new Promise(settled => inBackground(async () => {
    let restarted = false;
    try {
      restarted = await live(controller.signal, take, settled);
    } catch (error) {
      if (!controller.signal.aborted) lastError = error.message;
    } finally {
      if (polling === controller) {
        polling = undefined;
        connection = undefined;
        // Chrome's debugging notice is there only while Grok Build can do something.
        try { await reconcile(); } finally { settled(); }
      } else settled();
    }
    if (restarted && !polling) void connect();
  }));
  return entering;
}

/** Returns once BYOK was started anew, with another token. */
async function live(signal, take, settled) {
  elsewhere = false;
  const place = await discover(AbortSignal.any([signal, AbortSignal.timeout(5000)]));
  signal.throwIfAborted();
  if (place.closed) throw new Error('Grok BYOK 没有打开，打开后会自动连接。');
  const found = connectionOf(place);
  const browser = await restored;
  // Asked first: a browser that is not the one in use touches no tab.
  const entered = await ask(found, `enter?browser=${browser}&take=${take}`, { method: 'POST', signal });
  if (!entered.ok) throw new Error(`Grok BYOK 没有正常应答 (${entered.status})。`);
  signal.throwIfAborted();
  connection = { ...found, signal };
  lastError = undefined;
  await reconcile();
  settled();
  await poll(found, browser, signal);
  return true;
}

async function untilAbort(signal, work) {
  signal.throwIfAborted();
  let abort;
  try {
    return await Promise.race([
      new Promise((_, reject) => {
        abort = () => reject(signal.reason);
        signal.addEventListener('abort', abort, { once: true });
      }),
      Promise.resolve().then(() => {
        signal.throwIfAborted();
        return work();
      }),
    ]);
  } finally {
    signal.removeEventListener('abort', abort);
  }
}

async function discover(signal) {
  const missing = () => new Error('没有找到 Grok BYOK，请先安装并打开一次。');
  let port;
  try {
    return await untilAbort(signal, () => new Promise((resolve, reject) => {
      port = chrome.runtime.connectNative(HOST);
      port.onMessage.addListener(resolve);
      port.onDisconnect.addListener(() => {
        // Reading lastError acknowledges Chrome's native host error.
        const detail = chrome.runtime.lastError?.message;
        reject(detail ? new Error(`${missing().message} (${detail})`) : missing());
      });
      port.postMessage({});
    }));
  } finally {
    port?.disconnect();
  }
}

async function ask({ origin, token }, path, { signal, ...options }) {
  const timeout = path.startsWith('next?') ? 25_000 : 5_000;
  const deadline = AbortSignal.any([signal, AbortSignal.timeout(timeout)]);
  const reply = await fetch(`${origin}/__byok-api__/api/browser-devtools/${path}`, {
    ...options, signal: deadline, cache: 'no-store', redirect: 'error', headers: { ...options.headers, Authorization: `Bearer ${token}` },
  }).catch(() => { throw new Error('没有连上 Grok BYOK，打开后会自动连接。'); });
  signal.throwIfAborted();
  if (reply.status === 409) {
    elsewhere = true;
    throw new Error('Grok Build 正在用另一个浏览器。');
  }
  return reply;
}

/** Makes the debugger's tabs those of the group, whatever happened to either meanwhile. */
function reconcile() {
  const next = reconciliation.then(reconcileTabs);
  reconciliation = next.catch(() => {});
  return next;
}

async function reconcileTabs() {
  const rejoined = new Set(rejoining);
  rejoining.clear();
  const grouped = await groupedTabs();
  const inGroup = new Set(grouped.map(tab => tab.id));
  let changed = false;
  // Group membership alone can be stale after the user cancels debugging.
  for (const id of rejoined) if (inGroup.has(id)) changed = withheld.delete(id) || changed;
  const ours = connection ? grouped.filter(tab => !withheld.has(tab.id) && !blocked.has(tab.id) && usable(tab)) : [];
  const ids = new Set(ours.map(tab => tab.id));
  for (const id of tabs.keys()) if (!ids.has(id)) {
    if (!inGroup.has(id) && !withheld.has(id)) {
      withheld.add(id);
      changed = true;
    }
    letGo(id);
  }
  for (const { id } of ours) if (!tabs.has(id)) attach(id);
  if (changed) await saveWithheld();
  if (!tabs.has(active)) active = (ours.find(tab => tab.active) ?? ours[0])?.id;
}

function saveWithheld() {
  const next = savingWithheld.then(async () => {
    await restored;
    await chrome.storage.session.set({ withheld: [...withheld] });
  });
  savingWithheld = next.catch(() => {});
  return next;
}

function withhold(id) {
  rejoining.delete(id);
  withheld.add(id);
  letGo(id);
  return saveWithheld();
}

function usable({ url, pendingUrl, incognito }, origin = connection?.origin) {
  if (incognito || !origin) return false;
  const permitted = value => {
    if (value === 'about:blank') return true;
    try { webUrl(value, origin); return true; } catch { return false; }
  };
  return permitted(url) && (!pendingUrl || permitted(pendingUrl));
}

async function adopt(id, signal, explicitlyShared = false) {
  const tab = await chrome.tabs.get(id);
  signal?.throwIfAborted();
  if (!connection) throw new Error(lastError ?? 'Grok BYOK is disconnected.');
  if (blocked.has(id) || !isWeb(tab.url) || !usable(tab)) throw new Error('这个页面不能交给 Grok Build，请选择一个网站。');
  // Chrome may have put it to sleep, where the debugger does not reach.
  await chrome.tabs.update(id, { active: true });
  signal?.throwIfAborted();
  await addToGroup(id);
  if (explicitlyShared && withheld.delete(id)) await saveWithheld();
  await reconcile();
  signal?.throwIfAborted();
  await attached(id);
  signal?.throwIfAborted();
  active = id;
}

function attach(id) {
  const tab = createTab(id, connection.origin);
  const previous = leaving.get(id);
  tabs.set(id, tab);
  tab.ready = begin(tab, previous).catch(error => {
    lastError = error.message;
    if (tabs.get(id) === tab) tabs.delete(id);
    throw error;
  });
  // Whoever uses the tab is told; until then nobody is waiting.
  tab.ready.catch(() => {});
}

async function begin(tab, previous) {
  await previous;
  tab.lifetime.signal.throwIfAborted();
  try {
    await chrome.debugger.attach(tab.target, '1.3');
  } catch (error) {
    if (!/already attached/i.test(error.message)) throw error;
    // Recover an attachment retained across service worker restarts.
    await chrome.debugger.detach(tab.target);
    tab.lifetime.signal.throwIfAborted();
    await chrome.debugger.attach(tab.target, '1.3');
  }
  tab.attached = true;
  try {
    for (const name of ['Page', 'Runtime', 'Network', 'DOM', 'CSS', 'Debugger']) await tab.send(`${name}.enable`);
    await tab.send('Page.addScriptToEvaluateOnNewDocument', { source: vitalsScript, runImmediately: true });
  } catch (error) {
    await detach(tab);
    throw error;
  }
}

async function attached(id) {
  const tab = tabs.get(id);
  if (!tab) throw new Error(NO_TAB);
  await tab.ready;
  tab.lifetime.signal.throwIfAborted();
  return tab;
}

async function detach(tab) {
  if (!tab.attached) return;
  tab.attached = false;
  await chrome.debugger.detach(tab.target);
}

function letGo(id) {
  const tab = tabs.get(id);
  if (!tab) return leaving.get(id);
  tabs.delete(id);
  tab.lifetime.abort(new Error('The tab is no longer controlled.'));
  const gone = (tab.attached ? detach(tab) : tab.ready.catch(() => {}).then(() => detach(tab)))
    .catch(error => { lastError = error.message; })
    .finally(() => { if (leaving.get(id) === gone) leaving.delete(id); });
  leaving.set(id, gone);
  return gone;
}

chrome.debugger.onDetach.addListener(({ tabId }, reason) => {
  const tab = tabs.get(tabId);
  if (tab && !leaving.has(tabId)) {
    tab.attached = false;
    letGo(tabId);
  }
  // A canceled debugger session is a revocation even if ungrouping fails.
  if (reason === 'canceled_by_user') inBackground(async () => {
    await withhold(tabId);
    await chrome.tabs.ungroup(tabId);
  });
});

chrome.debugger.onEvent.addListener(({ tabId }, method, params) => {
  const tab = tabs.get(tabId);
  if (!tab) return;
  if (method === 'Fetch.requestPaused') {
    inBackground(() => onPausedRequest(tab, params));
  } else if (method === 'Page.frameNavigated' && !params.frame.parentId) {
    if (!usable(params.frame, tab.byok)) {
      blocked.add(tabId);
      letGo(tabId);
      return;
    }
    if (isWeb(params.frame.url)) append(tab.history, { kind: 'page', time: Date.now(), url: safeUrl(params.frame.url) });
  } else captureEvent(tab, method, params);
});

chrome.tabs.onUpdated.addListener((id, change, tab) => {
  if (tab && !usable(tab)) letGo(id);
  if ('url' in change && tab && usable(tab)) blocked.delete(id);
  if (change.groupId >= 0) rejoining.add(id);
  if ('groupId' in change || 'url' in change || 'status' in change) inBackground(wake);
});
chrome.tabs.onRemoved.addListener(id => {
  blocked.delete(id);
  rejoining.delete(id);
  letGo(id);
  inBackground(async () => {
    await restored;
    if (withheld.delete(id)) await saveWithheld();
  });
});
chrome.tabGroups.onUpdated.addListener(() => inBackground(wake));
chrome.runtime.onStartup.addListener(() => inBackground(wake));
chrome.runtime.onInstalled.addListener(() => inBackground(wake));

// Chrome stops an idle service worker, and BYOK may be started later than Chrome.
chrome.alarms.onAlarm.addListener(alarm => { if (alarm.name === 'wake') inBackground(wake); });
inBackground(async () => {
  if (!await chrome.alarms.get('wake')) await chrome.alarms.create('wake', { periodInMinutes: 0.5 });
});

async function poll(found, browser, signal) {
  while (!signal.aborted) {
    const next = await ask(found, `next?browser=${browser}`, { signal });
    if (next.status === 401) return;
    if (!next.ok) throw new Error(`Grok BYOK 没有正常应答 (${next.status})。`);
    if (next.status === 204) continue;
    await reconcile();
    const request = await next.json();
    const body = await replyTo(request, signal);
    const result = await ask(found, 'reply', {
      method: 'POST', headers: { 'Content-Type': 'application/json' }, body, signal,
    });
    if (!result.ok && result.status !== 404) throw new Error(`Grok BYOK 拒绝了工具回复 (${result.status})。`);
  }
}

const encoder = new TextEncoder();
const REPLY_LIMIT = 7 * 1024 * 1024;

async function replyTo(request, connectionSignal) {
  const { id, method, arguments: args, expires_ms: expires } = request;
  const remaining = expires - Date.now();
  if (!Number.isFinite(remaining) || remaining <= 0) return JSON.stringify({ id, error: 'Browser request expired.' });
  // Leave a small reply window before the server drops the pending request.
  const deadline = AbortSignal.timeout(Math.floor(Math.min(40_000, remaining > 1000 ? remaining - 250 : remaining)));
  const signal = AbortSignal.any([connectionSignal, deadline]);
  let used;
  const target = async id => {
    used = tabs.get(id);
    const tab = await attached(id);
    signal.throwIfAborted();
    return tab;
  };
  try {
    if (!args || typeof args !== 'object' || Array.isArray(args)) throw new Error('Browser arguments must be an object.');
    const value = await untilAbort(signal, async () => {
      if (method === 'browser_nav') return navigate(args, signal, target);
      const tab = await target(active);
      return untilAbort(tab.lifetime.signal, () => run(tab, method, args));
    });
    const body = JSON.stringify({ id, result: value === undefined ? {} : value });
    if (body.length > REPLY_LIMIT || encoder.encode(body).length > REPLY_LIMIT) {
      throw new Error('DevTools response exceeds the 7 MiB bridge limit.');
    }
    return body;
  } catch (error) {
    if (signal.aborted && used && tabs.get(used.target.tabId) === used) letGo(used.target.tabId);
    return JSON.stringify({ id, error: deadline.aborted ? 'Browser request expired.' : String(error?.message ?? error).slice(0, 2000) });
  }
}

async function navigate({ action, url, tabId }, signal, target) {
  if (['select', 'close'].includes(action) && (!Number.isInteger(tabId) || tabId < 0)) throw new Error('A valid tab ID is required.');
  if (action === 'list') return (await openTabs()).filter(tab => !blocked.has(tab.id) && usable(tab) && (tabs.has(tab.id) || isWeb(tab.url)))
    .map(({ id, url, title }) => ({ id, inGroup: tabs.has(id), selected: id === active, url: safeUrl(url), title }));
  if (action === 'select') {
    if (withheld.has(tabId)) throw new Error('The user took this page out of the Grok Build group. Leave it unless they ask for it; then they drag it back.');
    if (!tabs.has(tabId)) await adopt(tabId, signal);
    else {
      await target(tabId);
      await chrome.tabs.update(tabId, { active: true });
    }
    signal.throwIfAborted();
    active = tabId;
    return { tabId, action };
  }
  if (action === 'close') {
    if (!tabs.has(tabId)) throw new Error('Only pages in the Grok Build group can be closed.');
    await chrome.tabs.remove(tabId);
    return { tabId, action };
  }
  if (action === 'open') {
    const destination = webUrl(url, connection.origin);
    const id = await newGroupedTab();
    signal.throwIfAborted();
    await reconcile();
    const tab = await target(id);
    active = id;
    await go(tab, destination);
    return { tabId: id };
  }
  const tab = await target(active);
  if (action === 'navigate' || action === 'reload') {
    const entry = await currentEntry(tab);
    signal.throwIfAborted();
    if (action === 'navigate') return go(tab, webUrl(url, tab.byok, entry.url));
    webUrl(entry.url, tab.byok);
    return tab.send('Page.reload');
  }
  if (action !== 'back' && action !== 'forward') throw new Error('Unknown navigation action.');
  const { entries, currentIndex } = await tab.send('Page.getNavigationHistory');
  const entry = entries[currentIndex + (action === 'back' ? -1 : 1)];
  if (!entry) throw new Error(`Nothing to navigate ${action} to.`);
  signal.throwIfAborted();
  webUrl(entry.url, tab.byok);
  return tab.send('Page.navigateToHistoryEntry', { entryId: entry.id });
}

async function go(tab, url) {
  const result = await tab.send('Page.navigate', { url });
  if (result.errorText) throw new Error(result.errorText);
  return result;
}
