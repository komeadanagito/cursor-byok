//! Covers QueryOne's desktop controls for T3 pairing, device access and cloud discovery.
import assert from 'node:assert/strict';
import test from 'node:test';

const tunnel = {
  phase: 'connected', bound: true, connected: true,
  server_url: 'https://relay.example.org', url: 'https://relay.example.org/m/home',
  machine_id: 'home',
};
const pairing = { id: 'qr1', expires_at_ms: 2000 };
const link = { ...pairing, web: { link: tunnel.url + '/#secret', svg: '<svg/>' } };
const status = { enabled: true, web_tunnel: tunnel, pairing, approvals: [], devices: [] };

test('access decisions and discovery stay within the same-origin management API', async (t) => {
  const calls = [];
  globalThis.window = { location: new URL('http://127.0.0.1:12345/') };
  t.after(() => { delete globalThis.window; });
  t.mock.method(globalThis, 'fetch', async (url, options) => {
    calls.push([url, options.method ?? 'GET', options.body]);
    return Response.json({});
  });
  const { api } = await import('../src/shared/api.ts');
  await api.revokeRemotePairing('a/b');
  await api.decideRemoteApproval('a/b', true);
  await api.decideRemoteApproval('a/b', false);
  await api.retryRemoteWebTunnel();
  await api.checkRemoteReachability();
  await api.remoteEnvironments();
  assert.deepEqual(calls, [
    ['/__byok-api__/api/remote/pairing/a%2Fb', 'DELETE', undefined],
    ['/__byok-api__/api/remote/approvals/a%2Fb', 'POST', '{"allow":true}'],
    ['/__byok-api__/api/remote/approvals/a%2Fb', 'POST', '{"allow":false}'],
    ['/__byok-api__/api/remote/web-tunnel/retry', 'POST', undefined],
    ['/__byok-api__/api/remote/web-tunnel/reachability', 'POST', undefined],
    ['/__byok-api__/api/remote/environments', 'GET', undefined],
  ]);
});

test('only the issuer sees a live QR code, including when the same phone pairs twice', async () => {
  const { activePairing } = await import('../src/features/remote/remoteAccess.ts');
  assert.deepEqual(activePairing(status, link, 1999), link);
  assert.deepEqual(activePairing(status, null, 1999), { ...pairing, web: null });
  assert.equal(activePairing({ ...status, pairing: null }, link, 1999), null);
  assert.equal(activePairing(status, link, 2000), null);
  assert.equal(activePairing({ ...status, enabled: false }, link, 1000), null);
  assert.equal(activePairing({ ...status, pairing: { ...pairing, id: 'different' } }, link, 1000).web, null);
  assert.equal(activePairing({ ...status, web_tunnel: { ...tunnel, url: 'https://new.example.org/' } }, link, 1000).web, null);
});

test('pairing is offered only while the bound tunnel has a usable address', async () => {
  const { canPair } = await import('../src/features/remote/remoteAccess.ts');
  assert.equal(canPair(status), true);
  for (const phase of ['unbound', 'disabled', 'connecting', 'retrying', 'rejected', 'failed']) {
    assert.equal(canPair({ ...status, web_tunnel: { ...tunnel, phase } }), false);
  }
  assert.equal(canPair({ ...status, web_tunnel: { ...tunnel, url: null } }), false);
  assert.equal(canPair({ ...status, enabled: false }), false);
  assert.equal(canPair({ ...status, web_tunnel: { ...tunnel, url: 'https://else.example.org/m/home' } }), false);
  assert.equal(canPair({ ...status, web_tunnel: { ...tunnel, machine_id: 'second' } }), false);
});

test('pending approvals expire locally, and the oldest unexpired request is first', async () => {
  const { waitingApprovals, secondsLeft } = await import('../src/features/remote/remoteAccess.ts');
  const requests = [{id: 'c', expires_at_ms: 2800}, {id: 'a', expires_at_ms: 900}, {id: 'b', expires_at_ms: 1900}];
  assert.deepEqual(waitingApprovals(requests, 900).map(a => a.id), ['b','c']);
  assert.deepEqual(requests.map(a => a.id), ['c','a','b']);
  assert.equal(secondsLeft(1001, 0), 2);
  assert.equal(secondsLeft(1001, 1001), 0);
  assert.equal(secondsLeft(1001, 1100), 0);
});

test('online devices precede offline devices and newest pairings lead each group', async () => {
  const { sortDesktopClientSessions } = await import('../src/features/remote/remoteAccess.ts');
  const devices = [{online:false,paired_at_ms:3},{online:true,paired_at_ms:1},{online:true,paired_at_ms:2}];
  assert.deepEqual(sortDesktopClientSessions(devices).map(d => d.paired_at_ms), [2,1,3]);
  assert.equal(devices[0].paired_at_ms, 3);
});

test('relay login accepts only HTTPS roots and loopback development addresses', async () => {
  const { relayOrigin } = await import('../src/features/remote/remoteAccess.ts');
  assert.equal(relayOrigin('  https://Example.ORG:443/ '), 'https://example.org');
  assert.equal(relayOrigin('http://127.0.0.1:9090/'), 'http://127.0.0.1:9090');
  assert.equal(relayOrigin('http://[::1]:9090/'), 'http://[::1]:9090');
  for (const address of ['http://example.org', 'http://localhost.attacker.test', 'https://example.org/a', 'https://a:b@example.org', 'ftp://example.org', 'https://example.org/?test', 'https://example.org/#abc',
    'https:example.org', 'https://example.org/path/..', 'https://example.org:0', 'https://@example.org/',
    'https://example.org/#', 'https://example.org/?', 'https://exa\nmple.org/', '']) {
    assert.equal(relayOrigin(address), null, address);
  }
});

test('cloud discovery excludes this machine, repeated machines and untrusted links', async () => {
  const { cloudEnvironmentRows } = await import('../src/features/remote/remoteAccess.ts');
  const env = { id: 'away', name: 'Away', url: 'https://relay.example.org/m/away', online: true };
  const rows = cloudEnvironmentRows([
    env, { ...env, id: 'home', url: tunnel.url }, env,
    { ...env, id: 'extra', online: false, url: 'https://relay.example.org/m/extra' },
    { ...env, id: 'different-machine' },
    { ...env, id: '../path', url: 'https://relay.example.org/m/../path' },
    { ...env, id: 'redirect', url: 'https://relay.example.org/logout' },
    ...['blob:https://relay.example.org/m/host','javascript:alert(1)', 'https://else.example.org/m/host', 'https://user@relay.example.org/m/a', 'https://relay.example.org/m/a/#credential', 'https://relay.example.org/m/a/?redirect=evil', 'bad-address'].map((url, index) => ({ ...env, id: String(index), url })),
  ], tunnel);
  assert.deepEqual(rows.map(row => [row.id, row.online]), [['away', true], ['extra', false]]);
  assert.deepEqual(cloudEnvironmentRows([env], { ...tunnel, bound: false }), []);
});

test('each verification step uses its own relay credential and discards it once bound', async (t) => {
  globalThis.t = value => value;
  t.after(() => { delete globalThis.t; });
  const { verificationChallenge } = await import('../src/features/remote/remoteAccess.ts');
  const origin = 'https://relay.example.org';
  const verify = temp_token => verificationChallenge({ requires_2fa: true, temp_token }, origin);
  assert.deepEqual(verify('first'), { token: 'first', origin });
  assert.deepEqual(verify('second'), { token: 'second', origin });
  assert.equal(verificationChallenge({ requires_2fa: false, temp_token: 'old' }, origin), null);
  assert.throws(() => verify(''), /未收到两步验证凭据/);
});

test('online activity prioritizes user decisions, then failures, running and completed work, while offline counts disappear', async () => {
  const { environmentActivity } = await import('../src/features/remote/remoteAccess.ts');
  const activity = { completed: 4, running: 3, failed: 1, waiting_for_input: 2, waiting_for_approval: 5 };
  assert.deepEqual(environmentActivity({ online: true, activity }), [
    { phase: 'waiting_for_approval', count: 5 },
    { phase: 'waiting_for_input', count: 2 },
    { phase: 'failed', count: 1 },
    { phase: 'running', count: 3 },
    { phase: 'completed', count: 4 },
  ]);
  assert.deepEqual(environmentActivity({ online: false, activity }), []);
  assert.deepEqual(environmentActivity({ online: true, activity: {
    completed: 0, running: 4, waiting_for_approval: 0, waiting_for_input: 0, failed: 0,
  } }), [{ phase: 'running', count: 4 }]);
});

test('host enrollment only sends the selected server and email to the local management API', async (t) => {
  const calls = [];
  globalThis.window = { location: new URL('http://127.0.0.1:12345/') };
  t.after(() => { delete globalThis.window; });
  t.mock.method(globalThis, 'fetch', async (url, options) => {
    calls.push([url, options.method ?? 'GET', options.body]);
    return Response.json({ request: null });
  });
  const { api } = await import('../src/shared/api.ts');
  const path = '/__byok-api__/api/remote/web-tunnel/host-request';
  await api.remoteHostRequest();
  await api.createRemoteHostRequest({server_url:'https://test.example',email:'owner@example.org',password:'not-for-this-server'});
  await api.cancelRemoteHostRequest('request/a?x=1');
  assert.deepEqual(calls, [
    [path, 'GET', undefined],
    [path, 'POST', '{"server_url":"https://test.example","email":"owner@example.org"}'],
    [path + '?request_id=request%2Fa%3Fx%3D1', 'DELETE', undefined],
  ]);
});

test('asking a signed-in device to approve this host requires a valid email and relay origin', async () => {
  const { hostRequestTarget } = await import('../src/features/remote/hostRequest.ts');
  const email = 'Owner@example.org';
  assert.deepEqual(hostRequestTarget('https://RELAY.example.org/', ' Owner@example.org '), { server_url:'https://relay.example.org', email });
  assert.deepEqual(hostRequestTarget('http://127.0.0.1:4001', email), { server_url:'http://127.0.0.1:4001', email });
  for (const value of ['malformed', 'first@host', 'name @example.org', 'a@b@example.org', '']) {
    assert.equal(hostRequestTarget('https://relay.example.org', value), null);
  }
  assert.equal(hostRequestTarget('http://wrong.example.org', email), null);
  assert.equal(hostRequestTarget('https://wrong.example.org/auth', email), null);
});

test('only a pending or approved host request can expire locally and only a live request can show its code', async () => {
  const { currentHostRequest, isActiveHostRequestStatus } = await import('../src/features/remote/hostRequest.ts');
  const record = {request_id:'r1', server_url:'https://relay.example.org', email:'owner@example.org', code:'000A-1BCD', expires_at_ms:2000};
  for (const status of ['pending', 'approved']) {
    assert.equal(isActiveHostRequestStatus(status), true);
    assert.equal(currentHostRequest({ ...record, status }, 1999).code, '000A-1BCD');
    assert.equal(currentHostRequest({ ...record, status }, 2000).status, 'expired');
    assert.equal(currentHostRequest({ ...record, status }, 2000).code, '');
  }
  for (const status of ['linked','denied','cancelled','expired','failed']) {
    assert.equal(isActiveHostRequestStatus(status), false);
    assert.equal(currentHostRequest({ ...record, status }, 3000).status, status);
    assert.equal(currentHostRequest({ ...record, status }, 3000).code, '');
  }
  assert.equal(currentHostRequest(null, 3000), null);
});

test('a stale poll cannot replace a host request with a code for another target', async () => {
  const { sameHostRequest } = await import('../src/features/remote/hostRequest.ts');
  const active = {request_id:'r1', server_url:'https://relay.example.org',email:'O***@example.org', status:'pending', code:'12AB-XY98'};
  assert.equal(sameHostRequest(active, {...active, email:'o***@example.org', status:'approved'}), true);
  assert.equal(sameHostRequest(active, {...active, request_id:'r2'}), false);
  assert.equal(sameHostRequest(active, {...active, server_url:'https://else.example.org'}), false);
  assert.equal(sameHostRequest(active, {...active, email:'guest@example.org'}), false);
  assert.equal(sameHostRequest(active, {...active, code:'23BC-AB12'}), false);
});

test('the desktop never offers a code from a different relay or a malformed host response', async () => {
  const { currentHostRequest } = await import('../src/features/remote/hostRequest.ts');
  const server = 'https://relay.example.org';
  const record = { request_id:'r1', server_url:server, email:'o***@example.org', status:'pending', code:'12AB-XYZ9', expires_at_ms:2000 };
  assert.equal(currentHostRequest(record, 1000, server).code, '12AB-XYZ9');
  assert.equal(currentHostRequest(record, 1000, 'https://else.example.org'), null);
  for (const change of [
    { code:'12AB' }, { code:'1234-ILOU' }, { request_id:'' }, { expires_at_ms:NaN },
    { server_url:'http://unsafe.example.org' }, { server_url:server + '/wrong' },
  ]) {
    assert.equal(currentHostRequest({ ...record, ...change }, 1000), null);
  }
});

test('LAN pairing shows only the QR issued for this running listener without a cloud login', async () => {
  const { activePairing } = await import('../src/features/remote/remoteAccess.ts');
  const pairing = { id: 'one', expires_at_ms: 10 };
  const status = { enabled: true, web_tunnel: { bound: false }, lan_url: 'http://192.168.1.2:4567', pairing };
  const credential = { ...pairing, web: { link: status.lan_url + '/#code' } };
  assert.deepEqual(activePairing(status, credential, 1).web, credential.web);
  assert.equal(activePairing({...status, lan_url: null}, credential, 1).web, null);
});

test('Agent offers LAN pairing without an account only while phone control is on', async () => {
  const { canPairLan } = await import('../src/features/remote/remoteAccess.ts');
  assert.equal(canPairLan(null), false);
  assert.equal(canPairLan({enabled: false}), false);
  assert.equal(canPairLan({enabled: true, web_tunnel: {bound: false}}), true);
});
