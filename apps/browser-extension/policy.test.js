import assert from 'node:assert/strict';
import test from 'node:test';
import { connectionOf, isByok, safeHeaders, safeUrl, webUrl } from './policy.js';

const byok = 'http://127.0.0.1:3010';

test('only a port of this computer is connected to, with a well-formed token', () => {
  const token = 'a'.repeat(32);
  assert.deepEqual(connectionOf({ origin: byok, token }), { origin: byok, token });
  for (const origin of ['https://example.org', 'http://example.org:3010', 'http://127.0.0.1', `${byok}/x`]) {
    assert.throws(() => connectionOf({ origin, token }), undefined, origin);
  }
  assert.throws(() => connectionOf({ origin: byok, token: 'short' }));
});

test('any website can be opened, also relative to the page on screen', () => {
  assert.equal(webUrl('https://example.org/a', byok), 'https://example.org/a');
  assert.equal(webUrl('/t', byok, 'http://localhost:3000/x'), 'http://localhost:3000/t');
});

test('only websites can be opened: no files, scripts, browser pages or embedded credentials', () => {
  for (const url of ['file:///etc/hosts', 'javascript:alert(1)', 'chrome://settings', 'data:text/html,x', 'https://a:b@example.org', '/t', undefined]) {
    assert.throws(() => webUrl(url, byok), /http/, String(url));
  }
});

test('BYOK itself, which holds the keys, is not a website Grok Build can open', () => {
  for (const url of ['http://127.0.0.1:3010/x', 'http://localhost:3010', 'http://[::1]:3010', 'http://byok.localhost:3010']) {
    assert(isByok(url, byok), url);
    assert.throws(() => webUrl(url, byok), /BYOK/, url);
  }
  assert(!isByok('http://localhost:3000', byok));
  assert(!isByok('https://example.org:3010', byok));
});

test('navigation requires a nonempty string even when a base page is available', () => {
  for (const value of [undefined, null, '', '  ', 42]) {
    assert.throws(() => webUrl(value, byok, 'https://example.org/'), /http/);
  }
  assert.equal(webUrl('HTTPS://BÜCHER.example:443/a', byok), 'https://xn--bcher-kva.example/a');
});

test('loopback aliases on the management port stay private', () => {
  for (const host of ['127.0.0.2', '[::ffff:127.0.0.1]', 'LOCALHOST.', 'dev.localhost.']) {
    assert.equal(isByok(`http://${host}:3010/`, byok), true);
  }
  assert.equal(isByok('http://localhost.example:3010/', byok), false);
});

test('redacting a URL leaves order, repeated keys and untouched escaping intact', () => {
  assert.equal(safeUrl('https://example.org/?q=a%20b&token=one&token=two&code=x&foo=1#hidden'),
    'https://example.org/?q=a%20b&token=[redacted]&token=[redacted]&code=[redacted]&foo=1'
      .replaceAll('[redacted]', '%5Bredacted%5D'));
});

test('credential headers never appear in the DevTools result', () => {
  assert.deepEqual(safeHeaders({ Authorization: 'secret', COOKIE: 'secret', 'Set-Cookie': 'secret', 'Content-Type': 'application/json' }),
    { 'Content-Type': 'application/json' });
});
