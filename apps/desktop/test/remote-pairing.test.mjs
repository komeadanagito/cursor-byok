//! A browser needs a fresh link or desktop approval for the machine in its URL.
import test from 'node:test';
import assert from 'node:assert/strict';
import { Computers } from '../../../crates/remote-client/web/computers.js';
import { BrowserPairing, browserMachine } from '../../../crates/remote-client/web/pairing.js';

const store = () => {
  const data = new Map();
  return { getItem: key => data.get(key) ?? null, setItem: (key,value) => data.set(key,value), removeItem: key => data.delete(key) };
};
const ticket = {claim:'opaque-phone-secret', code:'ABCD-2345', expires_at_ms:Date.now()+300_000};
const response = (status, body = {}) => new Response(JSON.stringify(body), {status});
function setup(t) {
  const storage = store(), tab = store(), computers = new Computers(storage);
  const queue = [], requests = [];
  const before = globalThis.fetch;
  globalThis.fetch = async (url, options) => {
    assert.equal(url, 'api/pair');
    assert.equal(options.method,'POST');
    requests.push(JSON.parse(options.body));
    return queue.shift();
  };
  t.after(() => { globalThis.fetch = before; });
  const pairing = new BrowserPairing(computers, 'example.com/m/a/', tab);
  return {pairing, tab, queue, requests, computers};
}

test('a plain visit never grants access, a pending browser resumes after reload and consumes one approval', async t => {
  const {pairing,tab,queue,requests,computers} = setup(t);
  assert.equal(await pairing.open(''), 'unpaired');
  assert.equal(requests.length,0);
  queue.push(response(202,ticket),response(202,{pending:true}),response(200,{token:'device'}));
  assert.equal(await pairing.request(), 'waiting');
  assert.equal(pairing.pending.code, ticket.code);
  assert.equal(computers.current,null);
  assert.equal(requests[0].code,'');
  const restored = new BrowserPairing(computers,'example.com/m/a/',tab);
  assert.equal(await restored.open(''), 'waiting');
  assert.equal(await restored.poll(), 'waiting');
  assert.equal(computers.current,null);
  assert.equal(await restored.poll(), 'paired');
  assert.equal(computers.current.token,'device');
  assert.deepEqual(requests[2],{claim:ticket.claim});
  assert.equal(restored.pending,null);
  const other = new BrowserPairing(computers,'example.com/m/b/',tab);
  assert.equal(await other.open(''), 'unpaired');
  assert.equal(other.pending,null);
});

test('a denied or expired phone cannot silently request a new grant', async t => {
  const {pairing,queue,computers} = setup(t);
  for(const [status,expected] of [[403,'denied'],[410,'expired']]){
    queue.push(response(202,ticket),response(status));
    await pairing.request();
    assert.equal(await pairing.poll(),expected);
    assert.equal(pairing.pending,null);
    assert.equal(await pairing.open(''),'unpaired');
    assert.equal(computers.current,null);
  }
  queue.push(response(429));
  assert.equal(await pairing.request(),'limited');
});

test('cancelled approvals ignore late replies, including a successful poll', async t => {
  const {pairing,queue,requests,computers} = setup(t);
  let finish;
  queue.push(response(202,ticket),new Promise(resolve=>{finish=resolve}),response(410));
  await pairing.request();
  const inFlight = pairing.poll();
  pairing.cancel();
  assert.deepEqual(requests.at(-1),{claim:ticket.claim,cancel:true});
  finish(response(200,{token:'late'}));
  await inFlight;
  assert.equal(computers.current,null);
  assert.equal(pairing.pending,null);
});

test('a used QR preserves an existing session and an invalid response never saves an empty token', async t => {
  const {pairing,queue,computers} = setup(t);
  queue.push(response(200,{}),response(200,{token:'paired'}),response(410));
  assert.equal(await pairing.open('bad'),'offline');
  assert.equal(computers.current,null);
  assert.equal(await pairing.open('first'),'paired');
  assert.equal(await pairing.open('first'),'paired');
  assert.equal(computers.current.token,'paired');
});

test('only a local relay machine path is used for switching browsers', () => {
  assert.equal(browserMachine({host:'relay.test:8443',pathname:'/m/one/'}),'relay.test:8443/m/one/');
  assert.equal(browserMachine({host:'relay.test',pathname:'/'}),'relay.test');
});

test('file previews authenticate in headers and never embed tokens in image or request URLs', async () => {
  const {readFile} = await import('node:fs/promises');
  const source = await readFile(new URL('../../../crates/remote-client/web/app.js',import.meta.url),'utf8');
  assert.doesNotMatch(source,/api\/file\?token=/);
  assert.match(source,/Authorization: .Bearer /);
  assert.match(source,/URL.revokeObjectURL/);
});

test('forgetting this machine never selects or sends the credential for another tab', () => {
  const storage = store();
  const first = new Computers(storage, 'relay.test/m/one/');
  const second = new Computers(storage, 'relay.test/m/two/');
  first.add({id:'relay.test/m/one/',token:'one'});
  second.add({id:'relay.test/m/two/',token:'two'});
  first.told({name:'Laptop'});
  assert.equal(new Computers(storage,'relay.test/m/two/').current?.token,'two');
  const reloaded = new Computers(storage,'relay.test/m/one/');
  assert.equal(reloaded.current.token,'one');
  reloaded.forget(reloaded.current.id);
  assert.equal(reloaded.current,null);
  assert.equal(new Computers(storage,'relay.test/m/two/').current.token,'two');
  first.told({name:'Old tab'});
  assert.equal(new Computers(storage,'relay.test/m/one/').current,null);
});

test('a corrupt computer list or unavailable storage can still pair in this tab', () => {
  for (const storage of [
    {getItem: () => '{',setItem() {}},
    {getItem: () => '{"current":"m","list":{}}',setItem() {}},
    {getItem() {throw new Error('blocked')},setItem() {throw new Error('blocked')}},
  ]) {
    const computers = new Computers(storage,'m');
    assert.equal(computers.current,null);
    computers.add({id:'m',token:'ok'});
    assert.equal(computers.current.token,'ok');
    assert.equal(computers.deviceId,computers.deviceId);
  }
});

test('a revoked socket in an older tab cannot delete the newly paired browser credential', () => {
  const storage = store();
  const first = new Computers(storage,'a');
  first.add({id:'a',token:'old'});
  const second = new Computers(storage,'a');
  second.add({id:'a',token:'fresh'});
  first.forget('a');
  assert.equal(new Computers(storage,'a').current.token,'fresh');
  assert.equal(first.current,null);
});
