//! Keeps queue operations tied to their original conversation, message and acknowledgement.
import test from 'node:test';
import assert from 'node:assert/strict';

globalThis.location ??= { search: '?lang=en-US' };
const queued = () => import('../../../crates/remote-client/web/queued.js');
const messages = ['a','b','c','d','e'].map(id => ({id, text: '  ' + id + '\n  next'}));

test('the first three queued messages fit, and a longer queue leaves the third row for expanding', async () => {
  const { visibleQueuedMessages } = await queued();
  assert.deepEqual(visibleQueuedMessages(messages.slice(0,3), false), messages.slice(0,3));
  assert.deepEqual(visibleQueuedMessages(messages, false), messages.slice(0,2));
  assert.deepEqual(visibleQueuedMessages(messages, true), messages);
  assert.deepEqual(visibleQueuedMessages([], false), []);
});

test('keyboard moves insert before a server ID, null appends and undefined disables an edge', async () => {
  const { queuedRunMoves } = await queued();
  const rows = messages.slice(0,3);
  const targets = index => queuedRunMoves(rows, index).map(move => move.beforeRunId);
  assert.deepEqual(targets(0), [undefined, 'c']);
  assert.deepEqual(targets(1), ['a', null]);
  assert.deepEqual(targets(2), ['b', undefined]);
  assert.deepEqual(targets(-1), []);
  assert.deepEqual(queuedRunMoves(rows.slice(0,1), 0), []);
});

test('a multi-row drag produces a single server-relative target even when moving down or to the end', async () => {
  const { dropBefore } = await queued();
  assert.equal(dropBefore(messages, 0, 3), 'e');
  assert.equal(dropBefore(messages, 4, 0), 'a');
  assert.equal(dropBefore(messages, 1, 4), null);
  assert.equal(dropBefore(messages, 2, 2), undefined);
  assert.equal(dropBefore(messages, -1, 3), undefined);
  assert.equal(dropBefore(messages, 2, 5), undefined);
});

test('editing replaces the old UTF-8 bytes in the queue budget and never sends a blank or missing message', async () => {
  const { queuedEditError } = await queued();
  const rows = [{id:'x',text:'old'}, {id:'y',text:'a'.repeat(256*1024-4)}];
  assert.equal(queuedEditError(rows, 'x', '🤖'), null);
  assert.equal(queuedEditError(rows, 'x', '🤖!'), 'queue_full');
  assert.equal(queuedEditError(rows, 'y', '  😀  '), null);
  assert.equal(queuedEditError(rows, 'x', ' \n\t'), 'gone');
  assert.equal(queuedEditError(rows, 'missing', 'text'), 'gone');
});

function node(tag) {
  return {
    tag, children: [], style: {}, dataset: {}, scrollTop: 0, disabled: false,
    setAttribute(name, value) { this[name] = String(value); },
    removeAttribute(name) { delete this[name]; },
    addEventListener(event, action) { this[event] = action; },
    append(...children) { this.children.push(...children); },
    replaceChildren(...children) { this.children = children; },
    focus() { document.activeElement = this; },
  };
}

function all(root, match) {
  return [...(match(root) ? [root] : []), ...root.children.flatMap(n => n?.children ? all(n, match) : [])];
}

async function view(extra = {}) {
  const { createQueued } = await queued();
  globalThis.document = {createElement:node,createElementNS:(_,tag)=>node(tag)};
  const root = node('section');
  const calls = [], notices = [], recovered = [];
  const ui = createQueued(root, {
    request: async body => { calls.push(body); return {type:'done'}; },
    inform: text => notices.push(text),
    recover: (session, text) => {recovered.push([session,text]);return true;},
    ...extra,
  });
  const draw = (items = messages, extra = {}, id = 'one') => ui.draw(id, {queued:items, ...extra});
  const find = tag => all(root, n => n.tag === tag);
  const action = (label, index = 0) => all(root, n => n['aria-label'] === label)[index];
  const edit = (text, index = 0) => {
    action('Edit queued message', index).click();
    const field = find('textarea')[0];
    field.value = text;
    field.input();
    return field;
  };
  return {ui, root, calls, notices, recovered, draw, find, action, edit};
}

test('a long queue expands on a boundary move, paused work resumes only on command, and read-only work has no controls', async () => {
  const {root, calls, draw, find, action, ui} = await view();
  draw(messages, {queuePaused:true});
  assert.equal(root.hidden,false);
  assert.equal(find('li').length,2);
  assert.equal(find('li')[0]['aria-setsize'],'5');
  assert.ok(find('span').some(span => span.children.includes(messages[0].text)));
  assert.equal(action('Move up').disabled,true);
  assert.equal(calls.length,0);
  await action('Move down',1).click();
  assert.equal(find('li').length,5);
  await action('Resume queue').click();
  await action('Remove queued message',3).click();
  assert.deepEqual(calls, [
    {type:'queue_move',id:'b',beforeId:'d'},
    {type:'queue_resume'},
    {type:'queue_remove',id:'d'},
  ]);
  draw(messages, {asked:[{}]});
  assert.equal(action('Edit queued message').disabled,true);
  draw(messages, {readOnly:true});
  assert.equal(action('Remove queued message'),undefined);
  ui.clear();
  assert.equal(root.hidden,true);
  assert.equal(find('li').length,0);
});

test('an unchanged stream keeps the editor and IME intact, while refused or thrown saves retain the exact draft', async () => {
  const replies = [{type:'refused',code:'queue_full'}, null, {type:'done'}];
  const sent = [];
  const {draw, edit, notices, find, action} = await view({ request:async body => {
    sent.push(body);
    const reply = replies.shift();
    if (!reply) throw Error('offline');
    return reply;
  }});
  draw();
  const text = '  indented\n  中文  ';
  const field = edit(text);
  draw(messages.map(m => ({...m})), {running:true});
  assert.equal(find('textarea')[0],field);
  for (const event of [{isComposing:true},{repeat:true},{keyCode:229}]) {
    field.keydown({key:'Enter',ctrlKey:true,...event});
  }
  assert.equal(sent.length,0);
  for (let i=0;i<2;i++) {
    await action('Save changes').click();
    assert.equal(find('textarea')[0].value,text);
    assert.equal(notices.length,i+1);
  }
  await action('Save changes').click();
  assert.equal(find('textarea').length,0);
  assert.deepEqual(sent.at(-1),{type:'queue_edit',id:'a',text});
});

test('when a message runs before save, recover its changed edit once without replacing an existing composer draft', async () => {
  const {draw, edit, recovered, find} = await view();
  draw();
  edit('custom reply');
  draw(messages.slice(1));
  draw(messages.slice(1));
  assert.deepEqual(recovered,[['one','custom reply']]);
  assert.equal(find('textarea').length,0);
  edit(messages[1].text);
  draw([]);
  assert.equal(recovered.length,1);
  const occupied = await view({recover:()=>false});
  occupied.draw();
  occupied.edit('another reply');
  occupied.draw([]);
  assert.equal(occupied.notices.length,1);
  assert.equal(occupied.root.hidden,true);
});

test('a save owns its exit watch until the result arrives, and a late response cannot affect another conversation', async () => {
  let settle;
  const {draw, edit, action, notices, recovered, find} = await view({request:()=>new Promise(r=>settle=r)});
  draw();
  edit('new text');
  const saved = action('Save changes').click();
  draw(messages.slice(1));
  assert.equal(recovered.length,0);
  settle({type:'done'}); await saved;
  assert.equal(recovered.length,0);
  edit('other text');
  const failed = action('Save changes').click();
  draw(messages.slice(2));
  settle({type:'refused',code:'gone'}); await failed;
  assert.deepEqual(recovered,[['one','other text']]);
  edit('previous session');
  const late = action('Save changes').click();
  draw(messages,{},'two');
  edit('new session');
  const count = notices.length;
  settle({type:'refused',code:'gone'}); await late;
  assert.equal(notices.length,count);
  assert.equal(find('textarea')[0].value,'new session');
});

test('unfinished edits stay with their own conversation and a disconnected computer leaves no drafts behind', async () => {
  const {draw, edit, ui, find} = await view();
  draw();
  edit('draft one');
  draw(messages,{},'two');
  assert.equal(find('textarea').length,0);
  edit('draft two');
  draw();
  assert.equal(find('textarea')[0]?.value,'draft one');
  draw(messages,{},'two');
  assert.equal(find('textarea')[0]?.value,'draft two');
  ui.clear();
  draw();
  assert.equal(find('textarea').length,0);
});

test('a failed save in a background thread reopens its changes there, and a confirmed save stays closed', async () => {
  for (const accepted of [true,false]) {
    let finish;
    const {draw, edit, action, find, notices} = await view({request:()=>new Promise(r => finish = r)});
    draw();
    edit('keep only when unsaved');
    const save = action('Save changes').click();
    draw(messages,{},'two');
    finish(accepted ? {type:'done'} : {type:'refused',code:'queue_full'});
    await save;
    assert.equal(notices.length,0);
    draw();
    assert.equal(find('textarea')[0]?.value,accepted ? undefined : 'keep only when unsaved');
  }
});

test('navigation keys keep the same message ID and a second command cannot overlap a pending move', async () => {
  let finish;
  const calls = [];
  const {draw, action, find} = await view({request:body=>{calls.push(body);return new Promise(r => finish = r)}});
  draw(messages.slice(0,3));
  const grip = find('button').find(button => button['aria-keyshortcuts'] === 'ArrowUp ArrowDown');
  await grip.keydown({key:'ArrowUp',preventDefault(){}});
  await grip.keydown({key:'ArrowDown',repeat:true,preventDefault(){}});
  assert.equal(calls.length,0);
  const move = grip.keydown({key:'ArrowDown',preventDefault(){}});
  assert.equal(action('Remove queued message').disabled,true);
  await action('Remove queued message').click();
  assert.deepEqual(calls,[{type:'queue_move',id:'a',beforeId:'c'}]);
  finish({type:'done'});
  await move;
  assert.equal(action('Remove queued message').disabled,false);
});

test('stale details for another thread cannot show its queue while the next chat is opening', async () => {
  const {root, draw, edit, recovered} = await view();
  draw();
  edit('unsent');
  draw(messages, {session:'one'}, 'two');
  assert.equal(root.hidden,true);
  draw([],{},'one');
  assert.deepEqual(recovered,[['one','unsent']]);
});

test('resume waits for the interrupted turn to finish so an immediate click cannot silently pause again', async () => {
  const {draw, action, calls} = await view();
  draw(messages, {queuePaused:true,running:true});
  assert.equal(action('Resume queue').disabled,true);
  draw(messages, {queuePaused:true,running:false});
  assert.equal(action('Resume queue').disabled,false);
  await action('Resume queue').click();
  assert.deepEqual(calls,[{type:'queue_resume'}]);
});

test('image-only prompts show a live count and still support reordering and removal without a text editor', async () => {
  const {draw,find,action,calls} = await view();
  const entry = {id:'image',text:'',images:1};
  draw([entry,messages[0]]);
  const label = text => find('span').some(n => n.children.includes(text));
  assert.equal(label('1 image'),true);
  assert.equal(action('Edit queued message',1),undefined);
  draw([{...entry,images:2},messages[0]]);
  assert.equal(label('2 images'),true);
  assert.equal(label('1 image'),false);
  await action('Move down').click();
  await action('Remove queued message').click();
  assert.deepEqual(calls,[
    {type:'queue_move',id:'image',beforeId:null},
    {type:'queue_remove',id:'image'},
  ]);
});

test('clearing a caption keeps the original images on the host and sends only the changed text', async () => {
  const {draw,edit,find,action,calls} = await view();
  const rows = [{id:'mixed',text:'caption',images:2}];
  draw(rows);
  edit('');
  assert.equal(find('span').some(n => n.children.includes('2 images')),true);
  assert.equal(action('Save changes').disabled,false);
  await action('Save changes').click();
  assert.deepEqual(calls,[{type:'queue_edit',id:'mixed',text:''}]);
  draw([{...rows[0],text:''}]);
  assert.equal(action('Edit queued message'),undefined);
  assert.equal(find('span').some(n => n.children.includes('2 images')),true);
});
