//! Verifies model defaults across remote draft and connection lifetimes.
import assert from 'node:assert/strict';
import test from 'node:test';
import { StickyModels } from '../../../crates/remote-client/web/sticky-model.js';

const draft = { draft: '/project', agent: 'codex' };
const chat = { open:true, modelId:'m', tuning:{ effort:{ items:[{id:'high'}] }, context:{ items:[{id:'large'}] } } };
function fixture() {
  const disk = new Map(), sent = [];
  const command = async request => {
    sent.push(request);
    return request.type === 'menu' ? { type:'menu', items:[{id:'m'}] } : { type:'done' };
  };
  const reload = (computer = 'host', run = command) => new StickyModels(computer, key => disk.get(key), (key,value) => disk.set(key,JSON.parse(value)), run);
  const store = reload();
  store.save('/project', 'codex', 'm', {mode:'full-access', effort:'high',context:'large'});
  return { disk, sent, reload, store };
}

test('a refreshed draft restores validated model then supported options without permission mode', async () => {
  const {disk, sent, reload} = fixture();
  assert.deepEqual([...disk.values()], [{model:'m', effort:'high',context:'large'}]);
  const store = reload();
  await store.enter(draft);
  store.hear(draft, {...chat,modelId:'other'});
  assert.deepEqual(sent, [{type:'menu',kind:'model'}, {type:'pick',kind:'model',id:'m'}]);
  store.hear(draft,chat);
  store.hear(draft,chat);
  assert.deepEqual(sent.slice(2), [{type:'pick',kind:'context',id:'large'}, {type:'pick',kind:'effort',id:'high'}]);
});

test('computer, project and Agent isolate defaults and an existing or explicitly configured conversation wins', async () => {
  const {sent, reload, store} = fixture();
  await reload('another').enter(draft);
  await store.enter({...draft,draft:'/other'});
  await store.enter({...draft,agent:'claude'});
  await store.enter({session:'existing'});
  await store.enter(draft,{effort:'medium'});
  await store.enter(draft,{model:'chosen'});
  assert.deepEqual(sent,[]);
});

test('navigation and explicit edits invalidate outstanding catalog and tuning replies', async () => {
  const {sent,store} = fixture();
  const first = store.enter(draft);
  store.cancel();
  await first;
  assert.equal(sent.length,1);
  await store.enter(draft);
  await store.enter({session:'existing'});
  store.hear(draft,chat);
  assert.equal(sent.length,3);
});

test('unavailable models and unsupported options cannot be replayed', async () => {
  const {sent,store} = fixture();
  await store.enter(draft);
  store.hear(draft,{...chat,tuning:null});
  store.save('/project','codex','gone',{});
  await store.enter(draft);
  store.hear(draft,chat);
  assert.deepEqual(sent.map(request=>request.type), ['menu','pick','menu']);
});

test('a refused model never applies stored options to the host default, and a new model starts clean', async () => {
  const {disk, reload, store} = fixture();
  const commands = [];
  const rejected = reload('host', async request => {
    commands.push(request);
    return request.type === 'menu' ? {type:'menu',items:[{id:'m'}]} : {type:'refused'};
  });
  await rejected.enter(draft);
  rejected.hear(draft,chat);
  assert.deepEqual(commands.map(request=>request.kind), ['model','model']);
  store.save('/project','codex','m',{effort:'low'});
  assert.deepEqual([...disk.values()], [{model:'m', context:'large', effort:'low'}]);
  store.save('/project','codex','other',{mode:'full-access'});
  assert.deepEqual([...disk.values()], [{model:'other'}]);
});

test('an already selected model restores effort from the initial chat even if pick emits no second chat', async () => {
  const {store,sent} = fixture();
  const restoring = store.enter(draft);
  store.hear(draft, {...chat, tuning:{effort:chat.tuning.effort}});
  await restoring;
  assert.deepEqual(sent.at(-1), {type:'pick',kind:'effort',id:'high'});
});

test('a new edit while the matching model is being acknowledged cancels pending tuning', async () => {
  const {store,sent} = fixture();
  const restoring = store.enter(draft);
  store.hear(draft,chat);
  await Promise.resolve();
  store.cancel();
  await restoring;
  assert.deepEqual(sent.map(request => request.kind), ['model','model']);
});
