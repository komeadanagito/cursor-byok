//! A paired browser may opt into private Agent alerts scoped to the current computer.
import assert from 'node:assert/strict';
import test from 'node:test';
import { AgentNotifications } from '../../../crates/remote-client/web/notifications.js';

const waiting = { phase:'waiting_for_approval', session:'private-thread-id', title:'Sensitive task' };
const completed = { phase:'completed', session:'private-thread-id' };

function setup() {
  const saved = new Map(), sent = [], opened = [];
  let message;
  const worker = { postMessage: value => sent.push(value) };
  const browser = {
    document: { hidden:true },
    Notification: { permission:'default', requestPermission: async () => {
      browser.requests++;
      return browser.Notification.permission = 'granted';
    }},
    requests:0,
    navigator: { serviceWorker:{
      register: async () => ({ active:worker }),
      addEventListener: (name, callback) => { if(name === 'message') message = callback; },
    }},
    localStorage: {
      setItem: (key,value) => saved.set(key,value),
      getItem: key => saved.get(key),
      removeItem: key => saved.delete(key),
    },
  };
  const create = (key = 'machine-a') => new AgentNotifications(key, id => opened.push(id), browser);
  const click = (token,source = worker) => message({source,data:{type:'open',token}});
  return { create, browser, sent, saved, opened, click };
}

test('connecting and receiving activity never request notification permission', async () => {
  const {create,browser,sent} = setup();
  const alerts = create();
  await alerts.notify([waiting]);
  assert.equal(browser.requests,0);
  assert.deepEqual(sent,[]);
  browser.Notification.permission='denied';
  await alerts.enable(true);
  assert.equal(alerts.enabled,false);
  assert.equal(browser.requests,0);
  delete browser.Notification;
  assert.equal(create().available,false);
});

test('alerts hide task content, are quiet in the foreground and open only the originating thread once', async () => {
  const {create,browser,sent,saved,opened,click} = setup();
  const alerts = create();
  await alerts.enable(true);
  assert.equal(browser.requests,1);
  browser.document.hidden = false;
  await alerts.notify([waiting]);
  assert.deepEqual(sent,[]);
  browser.document.hidden = true;
  await alerts.notify([waiting]);
  assert.equal(sent.length,1);
  assert.ok(sent[0].token && sent[0].body);
  assert.doesNotMatch(JSON.stringify([sent,[...saved]]),/private-thread-id|Sensitive task/);
  click(sent[0].token, {});
  assert.deepEqual(opened,[]);
  click(sent[0].token);
  click(sent[0].token);
  assert.deepEqual(opened,[waiting.session]);
  assert.equal(create().enabled,true);
  assert.equal(create('machine-b').enabled,false);
});

test('only-when-needed keeps failures, input and approval, while suppressing successful completions', async () => {
  const {create,sent} = setup();
  const alerts = create();
  await alerts.enable(true);
  alerts.onlyNeeded(true);
  assert.equal(create().needed,true);
  await alerts.notify([completed,{...waiting,phase:'running'}]);
  assert.equal(sent.length,0);
  for (const phase of ['waiting_for_input','waiting_for_approval','failed']) {
    await alerts.notify([{session:'secret',phase}]);
  }
  assert.equal(sent.filter(m => m.type === 'show').length,3);
});

test('revoking a computer cancels pending permission and makes late clicks inert', async () => {
  const {create,browser,saved,opened,click,sent} = setup();
  const alerts = create();
  let grant;
  browser.Notification.requestPermission = () => new Promise(resolve => { grant = resolve; });
  const pending = alerts.enable(true);
  alerts.clear(true);
  browser.Notification.permission = 'granted';
  grant('granted');
  await pending;
  assert.equal(alerts.enabled,false);
  await alerts.enable(true);
  await alerts.notify([completed]);
  const token = sent.find(m => m.type === 'show').token;
  alerts.clear(true);
  click(token);
  assert.equal(saved.size,0);
  assert.equal(sent.at(-1).type,'clear');
  assert.deepEqual(opened,[]);
});

test('a failed worker registration can be retried without asking for permission again', async () => {
  const {create,browser} = setup();
  const alerts=create();
  const service = browser.navigator.serviceWorker;
  const register = service.register;
  service.register = async () => { throw new Error('unsupported'); };
  await alerts.enable(true);
  assert.equal(alerts.enabled,false);
  assert.equal(alerts.error,true);
  service.register = register;
  await alerts.enable(true);
  assert.equal(alerts.enabled,true);
  assert.equal(alerts.error,false);
  assert.equal(browser.requests,1);
});

test('simultaneous transitions are grouped by attention and outcome without revealing titles', async () => {
  const {create,sent} = setup();
  const alerts = create();
  await alerts.enable(true);
  await alerts.notify([waiting, {...waiting, session:'second'}, {...completed,session:'third'}]);
  assert.equal(sent.length,2);
  assert.match(sent[0].body,/2/);
  assert.doesNotMatch(sent[0].body,/Sensitive/);
});

test('a local alert worker cannot display or open alerts for another computer or browser tab', async () => {
  const {readFileSync} = await import('node:fs');
  const {runInNewContext} = await import('node:vm');
  const script = readFileSync(new URL('../../../crates/remote-client/web/activity-worker.js',import.meta.url),'utf8');
  const listeners = {}, notifications = [], seen = [], focused = [];
  const origin = 'https://relay.invalid/m/a/';
  const client = {
    url:origin, type:'window', id:'paired', visibilityState:'hidden',
    focus:() => focused.push(true), postMessage: message => seen.push(message),
  };
  const self = {
    addEventListener:(type,callback) => {listeners[type]=callback;},
    clients:{ get:async id => id === client.id ? client : null },
    registration:{ scope:origin, getNotifications:async()=>notifications,
      showNotification:async (title,options) => notifications.push({
        title,...options,close(){this.closed=true;},
      }),
    },
  };
  runInNewContext(script,{self,URL});
  const send = (name,event) => {
    let pending;
    listeners[name]({...event,waitUntil:promise => {pending=promise;}});
    return pending;
  };
  const data={type:'show',token:'nonce',body:'Needs approval'};
  await send('message',{source:{...client,url:'https://relay.invalid/m/b/'},data});
  assert.equal(notifications.length,0);
  await send('message',{source:client,data});
  const notice=notifications[0];
  assert.equal(notice.title,'QueryOne Agent');
  assert.equal(notice.data.token,'nonce');
  await send('notificationclick',{notification:notice});
  assert.equal(seen.pop().token,'nonce');
  assert.deepEqual(focused,[true]);
  client.url='https://relay.invalid/';
  await send('notificationclick',{notification:notice});
  assert.deepEqual(seen,[]);
  client.url=origin;
  notifications.push({data:{client:'second'},close(){this.closed=true;}});
  notice.closed=false;
  await send('message',{source:client,data:{type:'clear'}});
  assert.equal(notice.closed,true);
  assert.ok(!notifications[1].closed);
  assert.equal(listeners.fetch,undefined);
});

test('a worker replaced during a relay reconnect cannot interrupt local revocation or lose the next alert', async () => {
  const {create,browser,sent,saved} = setup();
  const alerts = create();
  const service = browser.navigator.serviceWorker;
  const register = service.register;
  const retired = { state:'activated', postMessage(){ throw new DOMException('redundant','InvalidStateError'); } };
  service.register = async () => ({active:retired});
  await alerts.enable(true);
  retired.state = 'redundant';
  service.register = register;
  await alerts.notify([waiting]);
  assert.equal(sent.filter(m=>m.type==='show').length,1);
  service.register = async () => ({active:retired});
  await alerts.enable(true);
  assert.doesNotThrow(()=>alerts.clear(true));
  assert.equal(alerts.enabled,false);
  assert.equal(saved.size,0);
});

test('a notification transport failure cannot block an unpaired device from clearing its access', async () => {
  const { create, browser, saved } = setup();
  const alerts = create();
  browser.navigator.serviceWorker.register = async () => ({ active:{
    postMessage() { throw new DOMException('detached','InvalidStateError'); },
  }});
  await alerts.enable(true);
  assert.doesNotThrow(() => alerts.clear(true));
  assert.equal(alerts.enabled, false);
  assert.equal(saved.size, 0);
});
