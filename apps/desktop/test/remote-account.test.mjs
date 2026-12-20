//! The browser relay account never supplies a machine credential or crosses an authorization boundary.
import test from 'node:test';
import assert from 'node:assert/strict';
import {CloudAccount, environmentRows} from '../../../crates/remote-client/cloud/session.js';

const origin = 'https://relay.example';
const machine = {id:'abc', name:'Studio',online:true,url:origin+'/m/abc'};
const browser = (key, age, current=false) => ({
  id:key.repeat(32), name:'Safari · iOS', current,
  issued_at_ms:Date.now() - age, expires_at_ms:Date.now() + 900000 - age,
});
const here = browser('a', 120000, true);
const other = browser('b', 90000);
const anonymous = {devices:[],csrf_token:'anonymous',expires_at_ms:Date.now()+900000,user:null,environments:[]};
const signedIn = {...anonymous,user:{email:'tester@example.com'},csrf_token:'authenticated',environments:[machine],devices:[here,other]};
const challenge = {requires_2fa:true,temp_token:'short-secret',user_email_masked:'t***@example.com'};
const response = (status, body) => new Response(body ? JSON.stringify(body) : null,{status});
const setup = () => {
  const calls = [], queue = [];
  const account = new CloudAccount(async (url,options) => {
    calls.push({url,...options});
    return queue.shift();
  });
  return {calls,queue,account};
};

test('the relay can only open the online computer explicitly named at this origin', () => {
  const invalid = [origin+'/m/other',origin+'/m/abc?secret',origin+'/m/abc#bad','https://evil.tld/m/abc','https://user:pw@relay.example/m/abc',origin+'/m/abc/api/file'];
  for (const url of invalid) assert.equal(environmentRows([{...machine,url}],origin).length,0,url);
  assert.equal(environmentRows([{...machine,id:'../abc'}],origin).length,0);
  const rows = environmentRows([machine,machine,{...machine,id:'off',online:false,url:origin+'/m/off/'}],origin);
  assert.equal(rows.length,2);
  assert.equal(rows[0].href,origin+'/m/abc/');
  assert.equal(rows[1].href,null);
});

test('login rotates the CSRF token and unlink verification stays scoped to that computer', async () => {
  const {calls,queue,account} = setup();
  queue.push(response(200,anonymous),response(202,challenge),response(200,signedIn),response(202,challenge),response(200,{...signedIn,environments:[]}),response(204),response(200,anonymous));
  await account.refresh();
  await account.login(' test@example.com ','pw');
  assert.deepEqual(JSON.parse(calls[1].body),{email:'test@example.com',password:'pw'});
  assert.equal(calls[1].headers['X-QueryOne-CSRF'],'anonymous');
  assert.equal(account.pending.masked,challenge.user_email_masked);
  assert.ok(!JSON.stringify(account.pending).includes(challenge.temp_token));
  await account.verify('001234');
  assert.equal(calls[2].url,'/api/cloud/login/2fa');
  assert.equal(account.pending,null);
  assert.equal(account.session.user.email,signedIn.user.email);
  await account.unlink('abc','again');
  assert.equal(calls[3].headers['X-QueryOne-CSRF'],'authenticated');
  assert.equal(calls[3].url,'/api/cloud/environments/abc/unlink');
  await account.verify('004400');
  assert.equal(calls[4].url,'/api/cloud/environments/abc/unlink/2fa');
  assert.deepEqual(JSON.parse(calls[4].body),{temp_token:challenge.temp_token,totp_code:'004400'});
  assert.equal(account.session.environments.length,0);
  await account.logout();
  assert.equal(account.session.user,null);
  for (const call of calls) {
    assert.equal(call.credentials,'same-origin');
    assert.equal(call.redirect,'error');
    assert.equal(call.cache,'no-store');
    assert.ok(!call.url.includes('short-secret'));
  }
});

test('stale refreshes cannot put a previously logged in account back on screen', async () => {
  const {queue,account} = setup();
  let complete;
  queue.push(response(200,signedIn),new Promise(resolve=>{complete=resolve}),response(204),response(200,anonymous));
  await account.refresh();
  const delayed = account.refresh();
  await account.logout();
  complete(response(200,signedIn));
  await delayed;
  assert.equal(account.session.user,null);
});

test('a spent challenge and a change of account both clear the pending action', async () => {
  const {queue,account,calls} = setup();
  queue.push(response(200,signedIn),response(202,challenge),response(410,{}),response(202,challenge),response(403,{}),response(200,anonymous));
  await account.refresh();
  await account.unlink('abc','pw');
  await assert.rejects(account.verify('111111'),{status:410});
  assert.equal(account.pending,null);
  await account.unlink('abc','pw');
  await assert.rejects(account.verify('222222'),{status:403});
  assert.equal(account.pending,null);
  assert.equal(account.session.user,null);
  await assert.rejects(account.unlink('abc','pw'));
  assert.equal(calls.length,6);
});

test('a mistyped OTP can retry within the original authorization window without reentering a password', async () => {
  const {queue,account,calls} = setup();
  queue.push(response(200,anonymous),response(202,challenge),response(401,{}),response(200,signedIn));
  await account.refresh();
  await account.login('user','password');
  const original = account.pending;
  await assert.rejects(account.verify('111111'),{status:401});
  assert.deepEqual(account.pending,original);
  await account.verify('123456');
  assert.equal(account.session.user.email,signedIn.user.email);
  assert.equal(calls[2].url,calls[3].url);
});

test('active computer summaries show actions first, zeros and offline counts stay hidden', () => {
  const activity = {failed:1,waiting_for_input:2,waiting_for_approval:1,running:4,completed:0};
  const [online] = environmentRows([{...machine,activity}],origin);
  assert.deepEqual(online.activity,[['waiting_for_approval',1],['waiting_for_input',2],['failed',1],['running',4]]);
  const [offline] = environmentRows([{...machine,online:false,activity}],origin);
  assert.deepEqual(offline.activity,[]);
});

test('T3 host approval is derived from the public key, a mismatched fingerprint never enables Add', async () => {
  const {hostKeyThumbprint,hostRequestCode,verifiedHostRequestCode} = await import('../../../crates/remote-client/cloud/host-request.js');
  const environmentPublicKey = '-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEAGb9ECWmEzf6FQbrBZ9w7lshQhqowtrbLDFw4rXAxZuE=\n-----END PUBLIC KEY-----';
  const host = {requestId:'hr_aaaaaaaaaaaaaaaa',environmentPublicKey,hostKeyThumbprint:'k1'};
  assert.equal(await hostRequestCode(host),'CYPP-M4EE');
  assert.equal(await verifiedHostRequestCode(host),null);
  host.hostKeyThumbprint = await hostKeyThumbprint(environmentPublicKey);
  assert.equal(await hostKeyThumbprint(environmentPublicKey.replaceAll('\n','\\n')),host.hostKeyThumbprint);
  const expected = await hostRequestCode(host);
  assert.equal(await verifiedHostRequestCode(host),expected);
  assert.equal(await verifiedHostRequestCode({...host,environmentPublicKey:'!'}),null);
  assert.equal(await verifiedHostRequestCode({...host,code:'ABCD-EFGH'}),null);
});

test('a signed-in user approves exactly one verified host fingerprint and can reject a malformed one', async () => {
  const {hostKeyThumbprint} = await import('../../../crates/remote-client/cloud/host-request.js');
  const environmentPublicKey = '-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEAGb9ECWmEzf6FQbrBZ9w7lshQhqowtrbLDFw4rXAxZuE=\n-----END PUBLIC KEY-----';
  const request = {requestId:'hr_abc',environmentPublicKey,hostKeyThumbprint:await hostKeyThumbprint(environmentPublicKey),reported:{hostName:'Studio'},status:'pending',expiresAt:new Date(Date.now()+100000).toISOString()};
  const mismatch = {...request,requestId:'hr_bad',hostKeyThumbprint:'spoof'};
  const {queue,calls,account} = setup();
  queue.push(response(200,signedIn),response(200,{requests:[request,mismatch]}),response(200,{...request,status:'approved'}),response(200,{...mismatch,status:'rejected'}));
  await account.refresh();
  const list = await account.hostRequests();
  assert.equal(list.length,2);
  assert.equal(list[1].code,null);
  await assert.rejects(account.decide(list[1],true));
  assert.equal(calls.length,2);
  await account.decide(list[0],true);
  assert.equal(calls[2].url,'/v1/client/host-requests/hr_abc/approve');
  assert.deepEqual(JSON.parse(calls[2].body),{hostKeyThumbprint:request.hostKeyThumbprint});
  assert.equal(calls[2].headers['X-QueryOne-CSRF'],'authenticated');
  await account.decide(list[1],false);
  assert.deepEqual(JSON.parse(calls[3].body),{});
  assert.equal(calls[3].url,'/v1/client/host-requests/hr_bad/reject');
});

test('browser sessions put this browser first, then newest first and omit expired or unaddressable entries', async () => {
  const { browserSessions } = await import('../../../crates/remote-client/cloud/session.js');
  const newest = browser('c',1000);
  const raw = [other,{...other,id:'../../devices'},newest,here,browser('d',910000),other];
  assert.deepEqual(browserSessions(raw,Date.now()), [here,newest,other]);
  assert.equal(raw[0],other);
  assert.deepEqual(browserSessions([other],other.expires_at_ms),[]);
});

test('signing out another browser keeps this login, CSRF token, active computers and pairing unchanged', async () => {
  const {queue,account,calls} = setup();
  queue.push(response(200,signedIn),response(204));
  await account.refresh();
  await account.logoutDevice(other.id);
  assert.equal(calls.length,2);
  assert.equal(calls[1].url,'/api/cloud/devices/'+other.id+'/logout');
  assert.equal(calls[1].method,'POST');
  assert.equal(calls[1].credentials,'same-origin');
  assert.equal(calls[1].redirect,'error');
  assert.equal(calls[1].headers['X-QueryOne-CSRF'],signedIn.csrf_token);
  assert.deepEqual(JSON.parse(calls[1].body),{});
  assert.deepEqual(account.session,{...signedIn,devices:[here]});
  await assert.rejects(account.logoutDevice(other.id),{status:404});
  assert.equal(calls.length,2);
});

test('the local logout endpoint stays separate and an unlink challenge cannot authorize device logout', async () => {
  const {queue,account,calls} = setup();
  queue.push(response(200,anonymous),response(200,signedIn),response(202,challenge));
  await account.refresh();
  await assert.rejects(account.logoutDevice(other.id),{status:401});
  await account.refresh();
  await assert.rejects(account.logoutDevice(here.id),{status:409});
  for (const id of ['../logout', 'f'.repeat(32), 'B'.repeat(32), other.id+'/test']) {
    await assert.rejects(account.logoutDevice(id),{status:404});
  }
  await account.unlink(machine.id,'password');
  const previous = account.pending;
  await assert.rejects(account.logoutDevice(other.id),{status:409});
  assert.deepEqual(account.pending,previous);
  assert.equal(calls.length,3);
});

test('a late poll cannot restore a signed-out browser and overlapping focus events issue one read', async () => {
  const {queue,account,calls} = setup();
  let complete;
  queue.push(response(200,signedIn),new Promise(resolve=>{complete=resolve}),response(204));
  await account.refresh();
  const first = account.refresh(),second = account.refresh();
  assert.equal(calls.length,2);
  await account.logoutDevice(other.id);
  complete(response(200,signedIn));
  await Promise.all([first,second]);
  assert.deepEqual(account.session.devices,[here]);
});

test('duplicate logout clicks stay single-use and late confirmation cannot revoke a new account’s entry', async () => {
  const {queue,account,calls} = setup();
  let complete;
  const replacement = {...signedIn,csrf_token:'new-session',devices:[browser('d',0,true)]};
  queue.push(response(200,signedIn),new Promise(resolve=>{complete=resolve}),response(200,replacement));
  await account.refresh();
  const pending = account.logoutDevice(other.id);
  await assert.rejects(account.logoutDevice(other.id),{status:409});
  await account.login('fresh@example.org','password');
  complete(response(204));
  await pending;
  assert.deepEqual(account.session,replacement);
  assert.equal(calls.length,3);
});

test('unknown or busy browser logouts reconcile the list without losing this login on an offline refresh', async () => {
  for (const code of [404,409]) {
    const {queue,account,calls} = setup();
    const expected = code === 404 ? {...signedIn,devices:[here]} : signedIn;
    queue.push(response(200,signedIn),response(code,{}),code===404 ? response(200,expected) : response(503,{}));
    await account.refresh();
    await assert.rejects(account.logoutDevice(other.id),{status:code});
    assert.deepEqual(account.session,expected);
    assert.equal(calls[2].url,'/api/cloud/session');
  }
});

test('a replaced cookie cannot leave a stale signed-in directory after a remote sign-out refusal', async () => {
  for (const status of [401,403]) {
    const {queue,account} = setup();
    queue.push(response(200,signedIn),response(status,{}),response(200,anonymous));
    await account.refresh();
    await assert.rejects(account.logoutDevice(other.id),{status});
    assert.deepEqual(account.session,anonymous);
  }
});

test('a missing session list is a malformed response, while a transport failure does not destroy a usable login', async () => {
  const {queue,account} = setup();
  queue.push(response(200,signedIn),response(200,{...signedIn,devices:null}),Promise.resolve(undefined));
  await account.refresh();
  await assert.rejects(account.refresh(),{status:502});
  await assert.rejects(account.logoutDevice(other.id),{status:0});
  assert.deepEqual(account.session,signedIn);
});

test('slow host approval polls share one read and a decision invalidates every earlier response', async () => {
  const {queue,account,calls} = setup();
  const pending = {requestId:'hr_abc',status:'pending',expiresAt:new Date(Date.now()+100000).toISOString()};
  let complete;
  queue.push(response(200,signedIn),new Promise(resolve=>{complete=resolve}),
    response(200,{...pending,status:'rejected'}),response(200,{requests:[]}));
  await account.refresh();
  const first = account.hostRequests(), next = account.hostRequests();
  assert.equal(calls.length,2);
  await account.decide(pending,false);
  assert.deepEqual(await account.hostRequests(),[]);
  complete(response(200,{requests:[pending]}));
  assert.deepEqual(await Promise.all([first,next]),[[],[]]);
  assert.equal(calls.length,4);
});

test('signing out in a sibling tab drops stale browsers and approvals even when reconnecting fails', async () => {
  const {queue,account} = setup();
  let complete;
  queue.push(response(200,signedIn),new Promise(resolve=>{complete=resolve}),response(503,{}));
  await account.refresh();
  const delayed = account.refresh();
  account.forget();
  await assert.rejects(account.refresh(),{status:503});
  complete(response(200,signedIn));
  await delayed;
  assert.equal(account.session,null);
  assert.deepEqual(await account.hostRequests(),[]);
  await assert.rejects(account.logoutDevice(other.id),{status:401});
});

test('a session that already expired before delivery cannot rearm the directory after reconnecting', async () => {
  const {queue,account,calls} = setup();
  queue.push(response(200,signedIn),response(200,{...signedIn,expires_at_ms:Date.now()}),response(200,anonymous));
  await account.refresh();
  await assert.rejects(account.refresh(),{status:401});
  assert.equal(account.session,null);
  assert.equal(calls.length,2);
  await account.refresh();
  assert.deepEqual(account.session,anonymous);
});
