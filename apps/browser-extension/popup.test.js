//! Exercises popup status rendering without opening Chrome.
import assert from 'node:assert/strict';
import test from 'node:test';

test('an unavailable active tab still gets connection status and never offers to share', async t => {
  const elements = Object.fromEntries(['status', 'share', 'unshare', 'take'].map(id =>
    [id, { hidden: true, addEventListener() {} }]));
  const requests = [];
  const originalChrome = globalThis.chrome;
  const originalDocument = globalThis.document;
  globalThis.document = { querySelector: selector => elements[selector.slice(1)] };
  globalThis.chrome = {
    tabs: { query: async () => [] },
    runtime: { sendMessage: async request => {
      requests.push(request);
      return { connected: true, count: 1, shared: false, elsewhere: false };
    } },
  };
  t.after(() => {
    globalThis.chrome = originalChrome;
    globalThis.document = originalDocument;
  });
  await import('./popup.js');
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(requests, [{ type: 'status', tabId: undefined }]);
  assert.match(elements.status.textContent, /已连接/);
  assert.equal(elements.share.hidden, true);
});
