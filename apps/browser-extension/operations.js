//! Executes the DevTools methods defined by the BYOK MCP catalog on one tab.

import { isByok, isWeb, safeHeaders, safeUrl, webUrl } from './policy.js';
import { recordingScript } from './recording.js';

export function createTab(tabId, byok) {
  const target = { tabId };
  const lifetime = new AbortController();
  return { target, byok, lifetime, requests: new Map(), scripts: new Map(), styles: new Map(), history: [], frames: [],
    paused: null, mock: null, recording: null, recorded: [], heap: null,
    send(name, args = {}) {
      lifetime.signal.throwIfAborted();
      return chrome.debugger.sendCommand(target, name, args);
    } };
}

export function append(list, value, max = 200) {
  list.push(value);
  if (list.length > max) list.shift();
}

export async function currentEntry(tab) {
  const { entries, currentIndex } = await tab.send('Page.getNavigationHistory');
  const entry = entries[currentIndex];
  if (!entry) throw new Error('The tab has no current navigation entry.');
  return entry;
}

const onSite = async (tab, url) => webUrl(url, tab.byok, (await currentEntry(tab)).url);

export function evaluate(tab, expression) {
  return tab.send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true }).then(reply => {
    if (reply.exceptionDetails) throw new Error(reply.exceptionDetails.exception?.description ?? reply.exceptionDetails.text);
    return reply.result.value ?? null;
  });
}

function pageFunction(tab, fn, ...args) {
  return evaluate(tab, `(${fn})(${args.map(value => JSON.stringify(value)).join(',')})`);
}

function snapshot() {
  const controls = [];
  for (const el of document.querySelectorAll('a[href],button,input,select,textarea,[role=button],[contenteditable]')) {
    const { width, height } = el.getBoundingClientRect();
    if (!width || !height) continue;
    const tag = el.tagName.toLowerCase();
    const name = el.getAttribute('name');
    controls.push({
      tag, role: el.getAttribute('role'),
      name: (el.getAttribute('aria-label') || el.innerText || el.getAttribute('placeholder') || '').trim().slice(0, 160),
      selector: el.id ? `#${CSS.escape(el.id)}` : name ? `${tag}[name="${CSS.escape(name)}"]` : null,
    });
    if (controls.length === 100) break;
  }
  return { title: document.title, text: document.body?.innerText.slice(0, 16_000), controls };
}

async function annotate(tab, id, enabled) {
  return pageFunction(tab, (overlayId, enable) => {
    if (!enable) {
      document.getElementById(overlayId)?.remove();
      return;
    }
    if (!document.body) return;
    const overlay = document.createElement('div');
    overlay.id = overlayId;
    overlay.style.cssText = 'position:fixed;inset:0;z-index:2147483647;pointer-events:none';
    [...document.querySelectorAll('a[href],button,input,select,textarea,[role=button]')].slice(0, 80).forEach((el, index) => {
      const box = el.getBoundingClientRect();
      if (!box.width || !box.height || box.bottom < 0 || box.top > innerHeight) return;
      const mark = document.createElement('span');
      mark.style.cssText = `position:absolute;left:${box.x}px;top:${box.y}px;width:${box.width}px;height:${box.height}px;outline:2px solid #e04e34;color:#fff;text-shadow:1px 1px #000`;
      mark.textContent = String(index + 1);
      overlay.append(mark);
    });
    document.body.append(overlay);
  }, id, enabled);
}

function validateStep(step) {
  const { action, selector, text, key, x, y, accept } = step ?? {};
  if (!['dialog', 'scroll', 'key', 'click', 'input', 'wait'].includes(action)) throw new Error('Invalid browser step action.');
  if (['click', 'input', 'wait'].includes(action) && (typeof selector !== 'string' || !selector.trim())) {
    throw new Error('A CSS selector is required.');
  }
  if (action === 'key' && (typeof key !== 'string' || !key.trim())) throw new Error('Key is required.');
  if ((text !== undefined && typeof text !== 'string') || (accept !== undefined && typeof accept !== 'boolean')
      || [x, y].some(value => value !== undefined && !Number.isFinite(value))) throw new Error('Invalid browser step parameters.');
}

async function perform(tab, step) {
  const { action, selector, text, key, x, y, accept } = step;
  if (action === 'dialog') return tab.send('Page.handleJavaScriptDialog', { accept: accept ?? false, promptText: text });
  if (action === 'scroll') return pageFunction(tab, (left, top) => scrollBy(left, top), x ?? 0, y ?? 400);
  if (action === 'key') {
    await tab.send('Input.dispatchKeyEvent', { type: 'keyDown', key });
    return tab.send('Input.dispatchKeyEvent', { type: 'keyUp', key });
  }
  const point = await pageFunction(tab, async (css, mode) => {
    for (let tries = 0; tries < 50; tries++) {
      const el = document.querySelector(css);
      if (el?.getClientRects().length && !el.disabled) {
        if (mode === 'wait') return true;
        el.scrollIntoView({ block: 'center' });
        if (mode === 'input') {
          if (el.type === 'password') throw new Error('Enter passwords yourself in Chrome.');
          el.focus();
          el.select?.();
          return true;
        }
        const { x, y, width, height } = el.getBoundingClientRect();
        return { x: x + width / 2, y: y + height / 2 };
      }
      await new Promise(resolve => setTimeout(resolve, 100));
    }
    throw new Error(`Timed out waiting for ${css}`);
  }, selector, action);
  if (action === 'input') return tab.send('Input.insertText', { text: text ?? '' });
  if (action === 'click') {
    await tab.send('Input.dispatchMouseEvent', { type: 'mousePressed', ...point, button: 'left', clickCount: 1 });
    return tab.send('Input.dispatchMouseEvent', { type: 'mouseReleased', ...point, button: 'left', clickCount: 1 });
  }
  return {};
}

const actions = {
  async browser_act(tab, { steps }) {
    if (!Array.isArray(steps) || steps.length > 20) throw new Error('Supply up to 20 steps.');
    steps.forEach(validateStep);
    for (const step of steps) {
      await perform(tab, step);
      if (tab.recording && !['click', 'input'].includes(step.action)) append(tab.recording.steps, step, 100);
    }
    return { completed: steps.length };
  },
  async browser_read(tab, { action, expression, annotate: boxes }) {
    if (action === 'snapshot') return pageFunction(tab, snapshot);
    if (action === 'evaluate' && typeof expression === 'string') return evaluate(tab, expression);
    if (action !== 'screenshot') throw new Error('Expected snapshot, screenshot, or an evaluation expression.');
    const overlay = boxes ? `__cursor_devtools_overlay_${crypto.randomUUID()}` : null;
    let failed = false;
    try {
      if (overlay) await annotate(tab, overlay, true);
      const { data } = await tab.send('Page.captureScreenshot', { format: 'png' });
      return { png: data };
    } catch (error) {
      failed = true;
      throw error;
    } finally {
      if (overlay) {
        try { await annotate(tab, overlay, false); }
        catch (error) { if (!failed) throw error; }
      }
    }
  },
  async browser_network(tab, { action, id }) {
    if (action === 'list') return Array.from(tab.requests.values(), ({ id, url, method, status, type, time }) => ({ id, url, method, status, type, time }));
    if (action === 'websocket') return tab.frames;
    if (action === 'har') return { log: { version: '1.2', creator: { name: 'Grok Build DevTools', version: '0.1' }, entries: Array.from(tab.requests.values(), request => ({
      startedDateTime: request.time, time: -1, request: { method: request.method, url: request.url, httpVersion: '', cookies: [],
        headers: harHeaders(request.headers), queryString: [], headersSize: -1, bodySize: -1 },
      response: { status: request.status ?? 0, statusText: request.statusText ?? '', httpVersion: '', cookies: [],
        headers: harHeaders(request.responseHeaders), redirectURL: '', headersSize: -1, bodySize: -1, content: { size: -1, mimeType: request.mimeType ?? '' } },
      cache: {}, timings: { send: -1, wait: -1, receive: -1 },
    })) } };
    if (action !== 'detail') throw new Error('Unknown network action.');
    const request = tab.requests.get(id);
    if (!request) throw new Error('Request is no longer in the log.');
    if (/^text\/plain(?:$|[; ])/i.test(request.mimeType ?? '')) {
      return { ...request, body: JSON.stringify('[Plain-text body available in Chrome DevTools]') };
    }
    if (!/^application\/json(?:$|[; ])/i.test(request.mimeType ?? '')) return request;
    const response = await tab.send('Network.getResponseBody', { requestId: id });
    if (tab.requests.get(id) !== request) throw new Error('Request is no longer in the log.');
    const limit = 16_000;
    if (response.body.length > (response.base64Encoded ? 4 * Math.ceil(limit / 3) : limit)) {
      return { ...request, bodyUnavailable: 'JSON response exceeds the size limit.' };
    }
    const text = response.base64Encoded ? new TextDecoder().decode(Uint8Array.from(atob(response.body), c => c.charCodeAt(0))) : response.body;
    let body;
    try {
      body = JSON.stringify(redactJson(JSON.parse(text)));
    } catch {
      return { ...request, bodyUnavailable: 'JSON response could not be parsed and redacted.' };
    }
    return body.length <= limit ? { ...request, body } : { ...request, bodyUnavailable: 'Redacted JSON exceeds the size limit.' };
  },
  async browser_performance(tab, { action }) {
    if (action === 'start') {
      if (tab.trace) throw new Error('A recording is already active.');
      const { frameTree } = await tab.send('Page.getFrameTree');
      await tab.send('Tracing.start', { categories: 'devtools.timeline', transferMode: 'ReportEvents' });
      tab.trace = { frameId: frameTree.frame.id, events: [], dropped: 0 };
      return { recording: true };
    }
    if (action === 'stop') {
      if (!tab.trace) throw new Error('Start a performance recording first.');
      const trace = tab.trace;
      const ended = new Promise(resolve => { trace.ended = resolve; });
      try {
        await tab.send('Tracing.end');
        await ended;
        return { events: trace.events, dropped: trace.dropped };
      } finally { tab.trace = null; }
    }
    if (action !== 'vitals') throw new Error('Unknown performance action.');
    return pageFunction(tab, () => ({ navigation: performance.getEntriesByType('navigation').map(entry => entry.toJSON()), ...globalThis.__cursorDevToolsVitals }));
  },
  async browser_memory(tab, { action }) {
    if (action === 'detached') return tab.send('DOM.getDetachedDomNodes');
    if (!['usage', 'snapshot', 'compare'].includes(action)) throw new Error('Unknown memory action.');
    await tab.send('Performance.enable');
    // Chrome refuses Runtime.getHeapUsage to extensions.
    const names = new Map([['JSHeapUsedSize', 'usedSize'], ['JSHeapTotalSize', 'totalSize'], ...['Documents', 'Nodes', 'JSEventListeners'].map(name => [name, name])]);
    const { metrics } = await tab.send('Performance.getMetrics');
    const current = Object.fromEntries(metrics.filter(item => names.has(item.name)).map(item => [names.get(item.name), item.value]));
    if (action === 'snapshot') tab.heap = current;
    if (action !== 'compare') return current;
    if (!tab.heap) throw new Error('Capture a memory baseline before comparing.');
    const change = Object.fromEntries(Object.entries(current).map(([key, value]) => [key, value - (tab.heap[key] ?? 0)]));
    return { baseline: tab.heap, current, change };
  },
  async browser_debug(tab, { action, url, line, condition, id }) {
    const method = { pause: 'pause', resume: 'resume', step_over: 'stepOver', step_into: 'stepInto', step_out: 'stepOut' }[action];
    if (method) return tab.send(`Debugger.${method}`);
    if (action === 'breakpoint') return tab.send('Debugger.setBreakpointByUrl', { url: await onSite(tab, url), lineNumber: line - 1, condition });
    if (action === 'remove') return tab.send('Debugger.removeBreakpoint', { breakpointId: id });
    if (action !== 'state') throw new Error('Unknown debugging action.');
    if (!tab.paused) return { paused: false };
    const frames = [];
    for (const frame of tab.paused.callFrames.slice(0, 8)) {
      const local = frame.scopeChain.find(scope => scope.type === 'local');
      const properties = local?.object.objectId ? await tab.send('Runtime.getProperties', { objectId: local.object.objectId, ownProperties: true }) : null;
      frames.push({ functionName: frame.functionName, location: frame.location,
        variables: properties?.result.slice(0, 30).map(item => ({ name: item.name, type: item.value?.type, value: item.value?.value })) });
    }
    return { paused: true, reason: tab.paused.reason, frames };
  },
  async browser_sources(tab, { action, id, path }) {
    if (action === 'list') return [...tab.scripts.values()].slice(-200);
    const script = tab.scripts.get(id);
    if (!script) throw new Error('Select a script id from the list.');
    if (action === 'original') {
      if (!script.sourceMapURL) throw new Error('The selected script has no source map.');
      const mapUrl = new URL(script.sourceMapURL, script.url);
      if (mapUrl.protocol !== 'data:') webUrl(mapUrl.href, tab.byok);
      const map = await pageFunction(tab, async url => {
        const response = await fetch(url, { credentials: 'omit', redirect: 'error' });
        if (!response.ok) throw new Error(`Source map HTTP ${response.status}`);
        const source = await response.text();
        if (source.length > 5 * 1024 * 1024) throw new Error('Source map exceeds 5 MiB.');
        return JSON.parse(source);
      }, mapUrl.href);
      if (!Array.isArray(map.sources)) throw new Error('Expected a single-section source map.');
      if (!path) return { sources: map.sources, sourceRoot: map.sourceRoot };
      const index = map.sources.indexOf(path);
      if (index < 0 || typeof map.sourcesContent?.[index] !== 'string') throw new Error('The chosen source is not embedded in this map.');
      return { path, source: map.sourcesContent[index].slice(0, 60_000) };
    }
    if (action !== 'read') throw new Error('Unknown source action.');
    const { scriptSource } = await tab.send('Debugger.getScriptSource', { scriptId: id });
    return { ...script, source: scriptSource?.slice(0, 60_000) };
  },
  async browser_element(tab, { selector }) {
    const { root } = await tab.send('DOM.getDocument');
    const { nodeId } = await tab.send('DOM.querySelector', { nodeId: root.nodeId, selector });
    if (!nodeId) throw new Error(`No element matches ${selector}`);
    const { object } = await tab.send('DOM.resolveNode', { nodeId });
    const [computed, rules, model, events] = await Promise.allSettled([
      tab.send('CSS.getComputedStyleForNode', { nodeId }),
      tab.send('CSS.getMatchedStylesForNode', { nodeId }),
      tab.send('DOM.getBoxModel', { nodeId }),
      tab.send('DOMDebugger.getEventListeners', { objectId: object.objectId }),
    ]).then(async results => {
      try { await tab.send('Runtime.releaseObject', { objectId: object.objectId }); }
      catch (error) { if (results.every(result => result.status === 'fulfilled')) throw error; }
      return results.map(result => {
        if (result.status === 'rejected') throw result.reason;
        return result.value;
      });
    });
    const framework = await pageFunction(tab, css => {
      const element = document.querySelector(css);
      if (!element) return null;
      const key = Object.keys(element).find(name => name.startsWith('__reactFiber$'));
      const vue = element.__vueParentComponent;
      if (vue) return { kind: 'Vue', component: vue.type?.name ?? vue.type?.__name, propNames: Object.keys(vue.props ?? {}) };
      if (key) {
        let fiber = element[key];
        while (fiber?.return && typeof fiber.type === 'string') fiber = fiber.return;
        return { kind: 'React', component: fiber?.type?.displayName ?? fiber?.type?.name, propNames: Object.keys(fiber?.memoizedProps ?? {}) };
      }
      const angular = globalThis.ng?.getComponent?.(element);
      return angular ? { kind: 'Angular', component: angular.constructor.name, propNames: Object.keys(angular) } : null;
    }, selector);
    return { ...computed, ...model, ...events, ...rules, framework };
  },
  async browser_emulate(tab, args) {
    if (args.width && args.height) await tab.send('Emulation.setDeviceMetricsOverride', { width: args.width, height: args.height, mobile: args.mobile ?? false, deviceScaleFactor: 1 });
    if (typeof args.dark === 'boolean') await tab.send('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-color-scheme', value: args.dark ? 'dark' : 'light' }] });
    if (args.offline !== undefined || args.latency !== undefined || args.throughput !== undefined) await tab.send('Network.emulateNetworkConditions', {
      offline: args.offline ?? false, latency: args.latency ?? 0, downloadThroughput: args.throughput ?? -1, uploadThroughput: args.throughput ?? -1,
    });
    if (args.cpu !== undefined) await tab.send('Emulation.setCPUThrottlingRate', { rate: args.cpu });
    if (args.timezone !== undefined) await tab.send('Emulation.setTimezoneOverride', { timezoneId: args.timezone });
    if (args.locale !== undefined) await tab.send('Emulation.setLocaleOverride', { locale: args.locale });
    if (args.latitude !== undefined && args.longitude !== undefined) await tab.send('Emulation.setGeolocationOverride', { latitude: args.latitude, longitude: args.longitude, accuracy: 50 });
    if (args.vision !== undefined) await tab.send('Emulation.setEmulatedVisionDeficiency', { type: args.vision });
    return { applied: true };
  },
  async browser_coverage(tab, { action }) {
    if (action === 'start') return tab.send('CSS.startRuleUsageTracking');
    if (action !== 'stop') throw new Error('Unknown coverage action.');
    const { ruleUsage } = await tab.send('CSS.stopRuleUsageTracking');
    const bySheet = new Map();
    for (const rule of ruleUsage) {
      const stats = bySheet.get(rule.styleSheetId) ?? { used: 0, unused: 0 };
      stats[rule.used ? 'used' : 'unused']++;
      bySheet.set(rule.styleSheetId, stats);
    }
    return [...bySheet].map(([styleSheetId, counts]) => ({ styleSheetId, url: tab.styles.get(styleSheetId), ...counts }));
  },
  async browser_intercept(tab, args) {
    if (args.action === 'clear') {
      await tab.send('Fetch.disable');
      tab.mock = null;
      return { active: false };
    }
    if (args.action !== 'set' || !['block', 'mock', 'delay'].includes(args.mode)) throw new Error('Unknown interception action.');
    const url = await onSite(tab, args.url);
    if (new URL(url).hash) throw new Error('Interception URLs cannot include fragments.');
    const rule = { url, mode: args.mode };
    if (rule.mode === 'delay') {
      rule.milliseconds = args.milliseconds ?? 0;
      if (!Number.isFinite(rule.milliseconds) || rule.milliseconds < 0 || rule.milliseconds > 5000) {
        throw new Error('Interception delay must be between 0 and 5000 milliseconds.');
      }
    }
    if (rule.mode === 'mock') {
      const body = args.body ?? '';
      if (typeof body !== 'string') throw new Error('Mock response body must be text.');
      if (body.length > 32_000) throw new Error('Mock response body exceeds 32,000 bytes.');
      const bytes = new TextEncoder().encode(body);
      if (bytes.length > 32_000) throw new Error('Mock response body exceeds 32,000 bytes.');
      rule.status = args.status ?? 200;
      if (!Number.isInteger(rule.status) || rule.status < 200 || rule.status > 599) {
        throw new Error('Mock response status must be an integer between 200 and 599.');
      }
      rule.body = btoa(String.fromCharCode(...bytes));
    }
    const previous = tab.mock;
    tab.mock = rule;
    try {
      await tab.send('Fetch.enable', { patterns: [{ urlPattern: url.replace(/[?*\\]/g, '\\$&') }] });
    } catch (error) {
      tab.mock = previous;
      throw error;
    }
    return { active: true, url };
  },
  async browser_storage(tab) {
    const keys = await pageFunction(tab, async () => ({ local: Object.keys(localStorage), session: Object.keys(sessionStorage),
      indexedDB: await indexedDB.databases(), caches: await caches.keys(),
      serviceWorkers: (await navigator.serviceWorker?.getRegistrations() ?? []).map(item => ({ scope: item.scope, script: item.active?.scriptURL })),
    }));
    const { cookies } = await tab.send('Network.getCookies');
    return { ...keys, cookies: cookies.map(({ name, domain, path, httpOnly, secure, expires, sameSite }) => ({ name, domain, path, httpOnly, secure, expires, sameSite })) };
  },
  async browser_history(tab, { kind }) { return tab.history.filter(event => !kind || event.kind === kind); },
  async browser_steps(tab, { action }) {
    if (action === 'start') {
      if (tab.recording) throw new Error('Stop the current recording first.');
      const binding = `__byok_record_${crypto.randomUUID().replaceAll('-', '')}`;
      await tab.send('Runtime.addBinding', { name: binding });
      try {
        const { identifier } = await tab.send('Page.addScriptToEvaluateOnNewDocument', { source: recordingScript(binding), runImmediately: true });
        tab.recording = { binding, identifier, steps: [] };
      } catch (error) {
        try { await tab.send('Runtime.removeBinding', { name: binding }); } catch {}
        throw error;
      }
      return { recording: true };
    }
    if (action === 'stop') {
      if (tab.recording) {
        const { identifier, binding, steps } = tab.recording;
        await tab.send('Page.removeScriptToEvaluateOnNewDocument', { identifier });
        tab.recorded = steps;
        tab.recording = null;
        try {
          await pageFunction(tab, name => {
            const recorders = globalThis.__cursorDevToolsRecorders;
            recorders?.[name]?.abort();
            if (recorders) delete recorders[name];
          }, binding);
        } catch {
          // Navigation may have already destroyed this document and its listeners.
        } finally {
          await tab.send('Runtime.removeBinding', { name: binding });
        }
      }
      return { steps: tab.recorded };
    }
    if (action !== 'replay') throw new Error('Unknown recording action.');
    if (tab.recording) throw new Error('Stop recording before replaying.');
    for (let offset = 0; offset < tab.recorded.length; offset += 20) {
      await actions.browser_act(tab, { steps: tab.recorded.slice(offset, offset + 20) });
    }
    return { completed: tab.recorded.length };
  },
};

export function run(tab, method, args) {
  if (!Object.hasOwn(actions, method)) throw new Error(`Unsupported browser operation: ${method}`);
  if (!args || typeof args !== 'object' || Array.isArray(args)) throw new Error('Browser arguments must be an object.');
  return actions[method](tab, args);
}

export const redactJson = value => Array.isArray(value) ? value.map(redactJson) : value && typeof value === 'object'
  ? Object.fromEntries(Object.entries(value).map(([name, item]) => [name,
    /password|secret|token|cookie|authorization|api[-_]?key|signature/i.test(name) ? '[redacted]' : redactJson(item)])) : value;
const harHeaders = headers => Object.entries(headers ?? {}).map(([name, value]) => ({ name, value: String(value) }));

export async function onPausedRequest(tab, event) {
  const options = tab.mock;
  if (!options || options.url !== event.request.url) return tab.send('Fetch.continueRequest', { requestId: event.requestId });
  if (options.mode === 'block') return tab.send('Fetch.failRequest', { requestId: event.requestId, errorReason: 'BlockedByClient' });
  if (options.mode === 'delay') {
    await new Promise(resolve => setTimeout(resolve, options.milliseconds));
    if (!tab.mock || tab.lifetime.signal.aborted) return;
    return tab.send('Fetch.continueRequest', { requestId: event.requestId });
  }
  return tab.send('Fetch.fulfillRequest', { requestId: event.requestId, responseCode: options.status,
    responseHeaders: [{ name: 'Content-Type', value: 'text/plain; charset=utf-8' }], body: options.body,
  });
}

export function captureEvent(tab, method, event) {
  if (method === 'Network.requestWillBeSent') {
    const { request, requestId, type, wallTime } = event;
    tab.requests.delete(requestId);
    if (!isWeb(request.url) || isByok(request.url, tab.byok)) return;
    const url = safeUrl(request.url);
    tab.requests.set(requestId, { id: requestId, url, method: request.method, headers: safeHeaders(request.headers), type,
      time: new Date(wallTime * 1000).toISOString() });
    if (tab.requests.size > 200) tab.requests.delete(tab.requests.keys().next().value);
    append(tab.history, { kind: 'network', id: requestId, url, time: Date.now() });
  } else if (method === 'Network.responseReceived' && tab.requests.has(event.requestId)) {
    const { status, statusText, mimeType, headers } = event.response;
    Object.assign(tab.requests.get(event.requestId), { status, statusText, mimeType, responseHeaders: safeHeaders(headers) });
  } else if (method === 'Network.webSocketCreated') {
    if (/^wss?:\/\//i.test(event.url) && URL.canParse(event.url) && !isByok(event.url, tab.byok)) {
      append(tab.frames, { id: event.requestId, url: safeUrl(event.url), type: 'created' });
    }
  } else if (method === 'Network.webSocketFrameReceived' || method === 'Network.webSocketFrameSent') {
    if (tab.frames.some(frame => frame.id === event.requestId)) append(tab.frames, { id: event.requestId,
      type: method.endsWith('Sent') ? 'sent' : 'received', opcode: event.response.opcode, length: event.response.payloadData.length });
  } else if (method === 'Runtime.bindingCalled' && tab.recording?.binding === event.name) {
    if (event.payload.length > 4_000) return;
    let step;
    try { step = JSON.parse(event.payload); } catch { return; }
    if (step && ['click', 'input'].includes(step.action) && typeof step.selector === 'string') {
      append(tab.recording.steps, { action: step.action, selector: step.selector, text: typeof step.text === 'string' ? step.text : undefined }, 100);
    }
  } else if (method === 'Runtime.consoleAPICalled') {
    append(tab.history, { kind: 'console', time: Date.now(), level: event.type, messages: event.args.slice(0, 20).map(arg => String(arg.value ?? arg.description ?? '').slice(0, 500)) });
  } else if (method === 'Runtime.exceptionThrown') {
    append(tab.history, { kind: 'console', time: Date.now(), level: 'exception', messages: [String(event.exceptionDetails.exception?.description ?? event.exceptionDetails.text).slice(0, 500)] });
  } else if (method === 'Debugger.paused') tab.paused = event;
  else if (method === 'Debugger.resumed') tab.paused = null;
  else if (method === 'Debugger.scriptParsed' && isWeb(event.url) && !isByok(event.url, tab.byok)) {
    tab.scripts.set(event.scriptId, { id: event.scriptId, url: safeUrl(event.url), sourceMapURL: event.sourceMapURL });
    if (tab.scripts.size > 1000) tab.scripts.delete(tab.scripts.keys().next().value);
  } else if (method === 'CSS.styleSheetAdded') {
    const { styleSheetId, sourceURL } = event.header;
    if (!isWeb(sourceURL) || isByok(sourceURL, tab.byok)) return;
    tab.styles.set(styleSheetId, safeUrl(sourceURL));
    if (tab.styles.size > 1000) tab.styles.delete(tab.styles.keys().next().value);
  } else if (method === 'CSS.styleSheetRemoved') tab.styles.delete(event.styleSheetId);
  else if (method === 'Tracing.dataCollected' && tab.trace) {
    for (const item of event.value) {
      const frameId = item.args?.data?.frame ?? item.args?.beginData?.frame ?? item.args?.frame;
      if (frameId !== tab.trace.frameId) continue;
      if (tab.trace.events.length < 600) tab.trace.events.push({ name: item.name, start_us: item.ts, duration_us: item.dur });
      else tab.trace.dropped++;
    }
  } else if (method === 'Tracing.tracingComplete' && tab.trace) tab.trace.ended?.();
}

export const vitalsScript = `(${function installVitals() {
  if (globalThis.__cursorDevToolsVitals) return;
  const metrics = globalThis.__cursorDevToolsVitals = { lcp: null, cls: 0, interactionDurations: {}, longAnimationFrames: [] };
  let sessionValue = 0;
  let sessionStart = 0;
  let previousShift = 0;
  for (const type of ['largest-contentful-paint', 'layout-shift', 'event', 'long-animation-frame']) {
    if (!PerformanceObserver.supportedEntryTypes.includes(type)) continue;
    new PerformanceObserver((list) => {
      for (const entry of list.getEntries()) {
        if (type === 'largest-contentful-paint') metrics.lcp = entry.startTime;
        if (type === 'layout-shift' && !entry.hadRecentInput) {
          if (entry.startTime - previousShift > 1000 || entry.startTime - sessionStart > 5000) {
            sessionStart = entry.startTime;
            sessionValue = 0;
          }
          previousShift = entry.startTime;
          sessionValue += entry.value;
          metrics.cls = Math.max(metrics.cls, sessionValue);
        }
        if (type === 'event' && entry.interactionId) metrics.interactionDurations[entry.interactionId] = Math.max(entry.duration, metrics.interactionDurations[entry.interactionId] ?? 0);
        if (type === 'long-animation-frame') { metrics.longAnimationFrames.push(entry.toJSON()); if (metrics.longAnimationFrames.length > 20) metrics.longAnimationFrames.shift(); }
      }
    }).observe({ type, buffered: true });
  }
}})()`;
