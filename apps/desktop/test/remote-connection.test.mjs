//! A revoked relay pairing cannot keep a live composer or keep retrying.
import assert from 'node:assert/strict';
import test from 'node:test';
import { Computers } from '../../../crates/remote-client/web/computers.js';
import { Link } from '../../../crates/remote-client/web/link.js';
import * as pairing from '../../../crates/remote-client/web/pairing.js';

test('only relay-hosted computers offer a return to the account directory', () => {
  assert.equal(pairing.directoryOf('/m/a12-b_/'), '/');
  for (const path of ['/', '/m/', '/m/machine/other/', '/__byok-api__/api/remote/agent/index.html']) {
    assert.equal(pairing.directoryOf(path), null);
  }
});

test('network loss keeps the pairing but a relay unlink cancels waiting requests and forgets just this device', async t => {
  const sockets = [];
  globalThis.WebSocket = class {
    static OPEN = 1;
    readyState = 1;
    constructor() { sockets.push(this); }
    send() {}
    close() { this.onclose({ code: 1000 }); }
  };
  globalThis.document = { addEventListener() {} };
  globalThis.addEventListener = () => {};
  globalThis.location = new URL('https://relay.test/m/home/');
  const computers = new Computers(null);
  computers.add({ id:'other', token:'two' });
  computers.add({ id:'home', token:'one' });
  const lost = [];
  const link = new Link(computers, { open() {}, closed() {}, unpaired: id => lost.push(id) });
  t.after(() => link.leave());
  for (const code of [1006, 1012, 1013]) {
    link.connect();
    sockets.at(-1).onclose({code});
    assert.deepEqual(lost,[]);
    assert.equal(computers.current.id, 'home');
  }
  link.connect();
  const pending = link.command({ type:'send', text:'private' });
  sockets.at(-1).onclose({code:4403});
  assert.deepEqual(lost, ['home']);
  assert.equal((await pending).type, 'refused');
  assert.equal(computers.current.id, 'other');
  assert.equal(computers.list.length, 1);
});

test('project search and file preview settle their own command without stealing an edit acknowledgement', async t => {
  let socket;
  globalThis.WebSocket = class {
    static OPEN = 1;
    readyState = 1;
    constructor() { socket=this; }
    send() {}
    close() {}
  };
  globalThis.document = {addEventListener(){}};
  globalThis.location = new URL('https://relay.test/m/office/');
  globalThis.addEventListener = () => {};
  const machines = new Computers(null);
  machines.add({id:'office',token:'one'});
  const noise=[];
  const link = new Link(machines, {message:x=>noise.push(x)});
  t.after(()=>link.leave());
  link.connect();
  const types = ['project_files','project_preview','done'];
  const pending = types.map(type=>link.command({type}));
  for(const type of types) socket.onmessage({data:JSON.stringify({type})});
  assert.deepEqual(noise,[]);
  assert.deepEqual((await Promise.all(pending)).map(reply=>reply.type),types);
});

function phoneConnection(t) {
  const sockets = [], events = {}, messages = [];
  let drops = 0;
  t.mock.timers.enable({ apis: ['setTimeout','Date'], now: 5 });
  t.mock.method(Math, 'random', () => 0.99999);
  const listen = (event, handler) => { events[event] = handler; };
  globalThis.document = { addEventListener: listen, hidden: false };
  globalThis.addEventListener = listen;
  globalThis.location = new URL('https://relay.test/m/home/');
  globalThis.WebSocket = class {
    static OPEN = 1;
    readyState = 0;
    constructor() { sockets.push(this); }
    send(value) { messages.push(JSON.parse(value)); }
    close(code = 1006) { this.readyState = 3; this.onclose({code}); }
    welcome() {
      this.readyState = 1;
      this.onopen();
      this.onmessage({data:JSON.stringify({type:'overview'})});
    }
  };
  const machines = new Computers(null);
  machines.add({id:'home',token:'token'});
  const link = new Link(machines, {
    open(){}, closed(){ drops++; }, unpaired(){}, slow(){}, message(){}, away(){},
  });
  t.after(() => link.leave());
  link.connect();
  return { sockets, events, messages, link, drops: () => drops, pass: ms => t.mock.timers.tick(ms) };
}

test('losing a working session retries quickly but repeated dial failures back off until a network wakeup', async t => {
  const { sockets, events, messages, link, pass } = phoneConnection(t);
  sockets[0].welcome();
  const pending = link.command({type:'send',text:'once'});
  sockets[0].close();
  assert.equal((await pending).type, 'refused');
  pass(250);
  assert.equal(sockets.length,2);
  sockets[1].close();
  pass(3999);
  assert.equal(sockets.length,2);
  pass(1);
  assert.equal(sockets.length,3);
  sockets[2].close();
  pass(4100);
  assert.equal(sockets.length,3);
  events.online();
  events.visibilitychange();
  assert.equal(sockets.length,4);
  sockets[3].welcome();
  pass(8000);
  assert.equal(sockets.length,4);
  assert.equal(messages.filter(row=>row.command?.type==='send').length,1);
  sockets[3].close(4403);
  events.online();
  events.visibilitychange();
  pass(400000);
  assert.equal(sockets.length,4,'revoked sessions stay disconnected');
});

test('a stalled handshake and a silent resumed connection each drop exactly once and can recover', t => {
  const { sockets, events, messages, drops, pass, link } = phoneConnection(t);
  pass(15000);
  assert.equal(drops(),1);
  assert.equal(sockets[0].readyState,3);
  pass(2000);
  assert.equal(sockets.length,2);
  sockets[1].welcome();
  events.visibilitychange();
  assert.equal(messages.at(-1),'overview');
  pass(12000);
  assert.equal(drops(),2);
  events.visibilitychange();
  assert.equal(sockets.length,3);
  sockets[2].welcome();
  link.leave();
  events.online();
  pass(400000);
  assert.equal(sockets.length,3,'leaving cancels every timer and wakeup');
});

test('a flapping relay does not refresh the fast retry until a session has stayed healthy', t => {
  const { sockets, pass } = phoneConnection(t);
  sockets[0].welcome();
  sockets[0].close();
  pass(250);
  assert.equal(sockets.length,2);
  sockets[1].welcome();
  sockets[1].close();
  pass(250);
  assert.equal(sockets.length,2);
  pass(3750);
  sockets[2].welcome();
  for (let i = 0; i < 4; i++) {
    pass(8000);
    sockets[2].onmessage({data:JSON.stringify({type:'overview'})});
  }
  sockets[2].close();
  pass(250);
  assert.equal(sockets.length,4);
});
