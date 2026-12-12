//! Defines which pages Grok Build can open and strips credentials from what it reads.

/** Where BYOK said it listens; nothing but this computer is ever connected to. */
export function connectionOf({ origin, token }) {
  const url = new URL(origin);
  if (url.protocol !== 'http:' || !['127.0.0.1', '[::1]'].includes(url.hostname)
      || !url.port || url.origin !== origin || !/^[a-f0-9]{32}$/.test(token)) {
    throw new Error('BYOK 给的连接地址不对。');
  }
  return { origin, token };
}

function parseUrl(value, base) {
  if (typeof value !== 'string' || !value.trim()) return null;
  try { return new URL(value, base); } catch { return null; }
}

const isHttp = url => url?.protocol === 'http:' || url?.protocol === 'https:';

export const isWeb = value => isHttp(parseUrl(value));

function managementUrl(url, byok) {
  if (!url || !byok) return false;
  const port = url.port || (['https:', 'wss:'].includes(url.protocol) ? '443' : '80');
  return port === new URL(byok).port
    && /^(127(?:\.\d{1,3}){3}|\[::1\]|\[::ffff:7f[0-9a-f]{2}:[0-9a-f]{1,4}\]|(?:.+\.)?localhost)\.?$/.test(url.hostname);
}

export const isByok = (value, byok) => managementUrl(parseUrl(value), byok);

export function webUrl(value, byok, base) {
  const url = parseUrl(value, base);
  if (!isHttp(url)) throw new Error('Expected an http or https URL.');
  if (url.username || url.password) throw new Error('Expected an http or https URL without a user name or password.');
  if (managementUrl(url, byok)) throw new Error('BYOK itself cannot be opened by Grok Build.');
  return url.href;
}

export function safeHeaders(headers = {}) {
  return Object.fromEntries(Object.entries(headers).filter(([name]) =>
    /^(accept|content-type|content-length|cache-control|date|server|vary|origin|sec-fetch-mode)$/i.test(name)));
}

export function safeUrl(value) {
  const url = new URL(value);
  url.search = url.search.replace(/([?&])([^=&]+)(?:=[^&]*)?/g, (part, separator, name) => {
    const key = new URLSearchParams(`${name}=`).keys().next().value;
    return /password|token|secret|session|api[-_]?key|signature|^code$/i.test(key)
      ? `${separator}${name}=%5Bredacted%5D` : part;
  });
  url.username = '';
  url.password = '';
  url.hash = '';
  return url.href;
}
