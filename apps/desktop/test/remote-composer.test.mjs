//! Remote composer keyboard and transcript clipboard behavior.
import assert from 'node:assert/strict';
import test from 'node:test';
import { Composer } from '../../../crates/remote-client/web/dock.js';
import { Transcript } from '../../../crates/remote-client/web/chat.js';

function element() {
  return {
    children: [], dataset: {}, style: {}, value: '',
    focus() {}, setAttribute(key, value) { this[key] = value; },
    addEventListener(event, action) { this[event] = action; },
    append(...children) { this.children.push(...children); },
    insertBefore(child) { this.append(child); },
    replaceChildren(...children) { this.children = children; },
  };
}

globalThis.document = { createElement: element, createElementNS: element };

test('IME commits, held keys and empty Enter never send or interrupt a turn', () => {
  const field = element(), button = element(), form = element();
  form.querySelector = selector => selector === 'textarea' ? field : button;
  const actions = [];
  globalThis.matchMedia = query => ({ matches: query === '(pointer: fine)' });
  const composer = new Composer(form, text => (actions.push(text), { taken: true }), () => actions.push('stop'));
  composer.update('one', true);
  const enter = props => field.keydown({ key: 'Enter', code: 'Enter', preventDefault() {}, ...props });
  enter({});
  composer.setDraft('中文');
  for (const props of [{ repeat: true }, { keyCode: 229 }, { isComposing: true }, { shiftKey: true }, { altKey: true }]) enter(props);
  assert.deepEqual(actions, []);
  globalThis.matchMedia = query => ({ matches: query === '(pointer: coarse)' });
  enter({ code: '' });
  assert.deepEqual(actions, []);
  enter({ code: 'Enter' });
  assert.deepEqual(actions, ['中文']);
});

test('copying either side of a conversation retains the original Markdown', async () => {
  const root = element();
  const copied = [];
  Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: text => copied.push(text) } });
  new Transcript(root).draw([
    { key: '1', kind: 'human', text: 'question' },
    { key: '2', kind: 'assistant', text: '**answer**', blocks: [{ runs: [{ text: 'answer', style: 'strong' }] }] },
  ]);
  for (const row of root.children) await row.children.at(-1).click();
  assert.deepEqual(copied, ['question', '**answer**']);
});

test('clipboard permission denial allows retry without reloading the thread', async () => {
  const root = element();
  const { copy } = await import('../../../crates/remote-client/web/copy.js');
  Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: async () => { throw new Error('denied'); } } });
  new Transcript(root).draw([{ key: '1', kind: 'human', text: 'retry' }]);
  const button = root.children[0].children.at(-1);
  await button.click();
  assert.equal(button['aria-label'], copy.copyFailed);
  navigator.clipboard.writeText = async () => {};
  await button.click();
  assert.equal(button['aria-label'], copy.copied);
});

function compose(storage, send = async () => ({ taken:true })) {
  const field = element(), button = element(), form = element();
  form.querySelector = selector => selector === 'textarea' ? field : button;
  const composer = new Composer(form, send, () => {}, storage);
  return {
    composer, field,
    write(value) { field.value = value; field.input(); },
    submit() { form.submit({ preventDefault() {} }); },
  };
}

function browserStorage() {
  const values = new Map();
  return {
    getItem: key => values.get(key),
    setItem: (key, value) => values.set(key, value),
    removeItem: key => values.delete(key),
  };
}

test('reloading restores only this computer and thread, including edits in a second tab', () => {
  const storage = browserStorage();
  const a = compose(storage), b = compose(storage);
  a.composer.update('thread',false,'office');
  b.composer.update('other',false,'office');
  a.write('keep spacing\n  ');
  b.write('a different draft');
  a.composer.update('thread',false,'home');
  assert.equal(a.field.value,'');
  a.write('local');
  for (const [place,machine,value] of [['thread','office','keep spacing\n  '],['thread','home','local'],['other','office','a different draft']]) {
    const fresh = compose(storage);
    fresh.composer.update(place,false,machine);
    assert.equal(fresh.field.value,value);
  }
});

test('a new thread takes the follow-up written during its first send, leaving an empty project draft', async () => {
  const storage = browserStorage();
  const sent = Promise.withResolvers();
  const box = compose(storage, () => sent.promise);
  box.composer.update('draft /code',false,'mac');
  box.write('first');
  box.submit();
  box.write('send next');
  box.composer.update('new',true,'mac');
  sent.resolve({taken:true,session:'new'});
  await sent.promise;
  assert.equal(box.field.value,'send next');
  const reload = compose(storage);
  reload.composer.update('new',true,'mac');
  assert.equal(reload.field.value,'send next');
  reload.composer.update('draft /code',false,'mac');
  assert.equal(reload.field.value,'');
});

test('a refused message and the next draft both survive navigation and retry without duplication', async () => {
  const storage = browserStorage();
  const sent = Promise.withResolvers();
  const box = compose(storage, () => sent.promise);
  box.composer.update('thread',true,'mac');
  box.write('retry this');
  box.submit();
  box.write('next prompt');
  box.composer.update('other',false,'mac');
  box.write('different');
  sent.resolve({taken:false});
  await sent.promise;
  assert.equal(box.field.value,'different');
  box.composer.update('thread',false,'mac');
  assert.equal(box.field.value,'retry this\n\nnext prompt');
  box.submit();
  await Promise.resolve();
  assert.equal(box.field.value,'retry this\n\nnext prompt');
});

test('a reply arriving after revocation cannot recreate a private draft', async () => {
  const storage = browserStorage(), sent = Promise.withResolvers();
  const box = compose(storage, () => sent.promise);
  box.composer.update('one',false,'other');
  box.write('safe');
  box.composer.update('one',false,'removed');
  box.write('secret');
  box.submit();
  box.write('unsent');
  box.composer.reset('removed');
  sent.resolve({taken:false});
  await sent.promise;
  assert.equal(box.field.value,'');
  const reload = compose(storage);
  reload.composer.update('one',false,'removed');
  assert.equal(reload.field.value,'');
  reload.composer.update('one',false,'other');
  assert.equal(reload.field.value,'safe');
});

test('an old send acknowledgment never erases newer text written in another tab', async () => {
  const storage = browserStorage(), sent = Promise.withResolvers();
  const a = compose(storage, () => sent.promise), b = compose(storage);
  a.composer.update('one',false,'home');
  a.write('older');
  a.submit();
  b.composer.update('one',false,'home');
  b.write('keep this');
  sent.resolve({taken:true});
  await sent.promise;
  const reload = compose(storage);
  reload.composer.update('one',false,'home');
  assert.equal(reload.field.value,'keep this');
});

test('a follow-up waiting in the queue is never drawn as a delivered human turn', async () => {
  const {shownRows} = await import('../../../crates/remote-client/web/model.js');
  const chat = {running:true, asked:[{id:1}], queued:[{id:'abc', text:'queued'}]};
  const rows = [{key:1,kind:'human',text:'first'}];
  assert.deepEqual(shownRows(rows, chat, {text:'queued',after:1}), rows);
  assert.deepEqual(shownRows(rows, {...chat, running:false,queuePaused:true}, {text:'queued',after:1}), rows);
});

test('the send control works on an image alone and never turns its Enter into a stop',async()=>{
  const sends=[];
  const {composer,field}=compose(browserStorage(),text=>(sends.push(text),{taken:true}));
  composer.update('thread',true,'device');
  composer.attachments(1,true);
  assert.equal(composer.button.disabled,true);
  composer.attachments(1,false);
  assert.equal(composer.button.disabled,false);
  assert.equal(composer.button.dataset.action,'send');
  field.keydown({key:'Enter',code:'Enter',preventDefault(){}});
  await Promise.resolve();
  assert.deepEqual(sends,['']);
  composer.attachments(0,false);
  assert.equal(composer.button.dataset.action,'stop');
});
