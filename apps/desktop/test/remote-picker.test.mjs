//! Validates the shared QueryOne model picker against T3 search, keyboard and IME behavior.
import assert from 'node:assert/strict';
import test from 'node:test';
globalThis.location ??= { search: '?lang=en-US' };
const { filterModels, modelPicker } = await import('../../../crates/remote-client/web/tune.js');

const items = [
  { id:'fast-gpt', label:'GPT-5 Codex', name:'gpt-5-codex' },
  { id:'claude', label:'Claude Sonnet', name:'claude-sonnet-4' },
  { id:'base', label:'GPT-5', name:'gpt-5' },
  { id:'accent', label:'Modèle Pro', name:'other' },
];

test('a model name exact match outranks its variants, tokens may span fields and equivalent accents match', () => {
  const ids = (query, family = '') => filterModels(items, family, query).map(item => item.id);
  assert.deepEqual(ids(''),items.map(item=>item.id));
  assert.deepEqual(ids(' GPT-5 '),['base','fast-gpt']);
  assert.deepEqual(ids('  CODEX    openai '),['fast-gpt']);
  assert.deepEqual(ids('gpt5'),['fast-gpt','base']);
  assert.deepEqual(ids('mode\u0300le'),['accent']);
  assert.deepEqual(ids('claude','openai'),[]);
});

function node(tag) {
  return {
    tag, children: [], dataset:{}, value:'', disabled:false, hidden:false,
    style:{ setProperty(name, value) { this[name] = value; } },
    querySelectorAll() { return []; },
    setAttribute(name, value) {
      this[name] = String(value);
      if (name === 'data-family') this.dataset.family = String(value);
    },
    removeAttribute(name) { delete this[name]; },
    addEventListener(name, callback) { this[name] = callback; },
    append(...children) { this.children.push(...children); },
    replaceChildren(...children) { this.children = children; },
    scrollIntoView() { this.scrolled = true; },
    focus() { document.activeElement = this; },
  };
}

function find(root, match) {
  return [...(match(root) ? [root] : []), ...root.children.flatMap(n => n?.children ? find(n, match) : [])];
}

function picker(touch = false) {
  globalThis.document = {createElement:node, createElementNS:(_,tag) => node(tag)};
  globalThis.matchMedia = () => ({matches:touch});
  const picked = [];
  const root = modelPicker(items, 'claude', id => picked.push(id), node('div'), () => picked.push('closed'));
  const search = find(root, n => n.tag === 'input')[0];
  const action = label => find(root, n => n.tag === 'button' && n['aria-label'] === label)[0];
  const rows = () => find(root, n => n.role === 'option');
  const active = () => rows().find(n => n['aria-selected'] === 'true');
  const type = text => {search.value = text; search.selectionStart = search.selectionEnd = text.length; search.input();};
  const press = (key, extra) => search.keydown({key, preventDefault() {}, stopPropagation() {}, ...extra});
  return {root,search,action,rows,active,type,press,picked};
}

test('one combobox moves the highlight without changing the selected model until Enter', () => {
  const {root,search,rows,active,press,picked} = picker();
  assert.equal(search.role,'combobox');
  assert.equal(search['aria-controls'],find(root, n=>n.role === 'listbox')[0].id);
  assert.equal(rows().length,4);
  assert.equal(active(),rows()[1]);
  press('ArrowUp'); press('ArrowUp');
  assert.equal(active(),rows()[3]);
  assert.equal(active().id,search['aria-activedescendant']);
  assert.equal(active().scrolled,true);
  assert.equal(rows()[1]['aria-current'],'true');
  assert.deepEqual(picked,[]);
  press('Enter');
  assert.deepEqual(picked,['accent']);
});

test('IME confirmation, held Enter, and no search results cannot accidentally choose a model', () => {
  const {search,active,rows,type,press,picked,action} = picker();
  type('gpt');
  for (const extra of [{isComposing:true},{keyCode:229},{repeat:true}]) press('Enter',extra);
  assert.deepEqual(picked,[]);
  type('no-such-model');
  assert.equal(rows().length,0);
  assert.equal(search['aria-activedescendant'],undefined);
  assert.equal(action('Select model').disabled,true);
  press('Enter');
  assert.deepEqual(picked,[]);
  action('Clear search').click();
  assert.equal(search.value,'');
  assert.equal(active(),rows()[1]);
  press('Escape');
  assert.deepEqual(picked,['closed']);
});

test('a touch family change keeps the keyboard closed and exposes explicit choose and close buttons', () => {
  const {root,search,rows,picked,action} = picker(true);
  assert.equal(root.tabIndex, -1);
  action('openai').click();
  assert.equal(rows().length,2);
  assert.notEqual(document.activeElement,search);
  action('Select model').click();
  action('Close').click();
  assert.deepEqual(picked,['fast-gpt','closed']);
});

test('an empty left arrow and Shift+Tab enter the selected family without taking ordinary caret movement', () => {
  const {search,press,type,action} = picker();
  search.focus(); type('abcd');
  press('ArrowLeft');
  assert.equal(document.activeElement,search);
  press('Tab',{shiftKey:true});
  assert.equal(document.activeElement,action('All models'));
  action('openai').click(); type('');
  assert.equal(document.activeElement,search);
  press('ArrowLeft');
  assert.equal(document.activeElement,action('openai'));
});

test('a single-brand catalog hides the redundant family rail and keeps keyboard navigation in the search field', () => {
  globalThis.document = {createElement:node, createElementNS:(_,tag) => node(tag)};
  globalThis.matchMedia = () => ({matches:false});
  const single = [{ id:'gpt-5.4', label:'GPT-5.4', name:'gpt-5.4' }];
  const root = modelPicker(single, 'gpt-5.4', () => {}, node('div'), () => {});
  const rail = find(root, n => n.className === 'families')[0];
  const search = find(root, n => n.tag === 'input')[0];
  assert.equal(rail.hidden, true);
  search.focus();
  search.keydown({key:'ArrowLeft', preventDefault() {}, stopPropagation() {}});
  assert.equal(document.activeElement, search);
  search.keydown({key:'Tab', shiftKey:true, preventDefault() {}, stopPropagation() {}});
  assert.equal(document.activeElement, search);
});

test('model picker supports sliding family indicator, in-place selection update, and cross-column keyboard navigation', () => {
  globalThis.document = {createElement:node, createElementNS:(_,tag) => node(tag)};
  globalThis.matchMedia = () => ({matches:false});
  const radioLow = Object.assign(node('button'), { role: 'radio', 'aria-checked': 'false', disabled: false });
  const radioHigh = Object.assign(node('button'), { role: 'radio', 'aria-checked': 'true', disabled: false });
  const tuning = node('div');
  tuning.append(radioLow, radioHigh);
  tuning.querySelector = sel => sel.includes('aria-checked="true"') ? radioHigh : radioLow;
  tuning.querySelectorAll = () => [radioLow, radioHigh];
  tuning.contains = target => target === radioLow || target === radioHigh;
  const events = [];
  const root = modelPicker(items, 'claude', id => events.push(['pick', id]), tuning, () => events.push(['close']));
  const indicator = find(root, n => n.className === 'family-indicator')[0];
  assert.ok(indicator, 'provider rail should include animated sliding .family-indicator');
  assert.equal(typeof root.setCurrent, 'function', 'picker should expose setCurrent for stay-open updates');

  // Updating current model in-place moves aria-current without closing.
  root.setCurrent('base');
  const rows = find(root, n => n.role === 'option');
  assert.equal(rows.find(r => r['aria-current'] === 'true')?.title, 'GPT-5');

  // ArrowRight at end of search jumps to checked effort radio; ArrowLeft returns to search.
  const search = find(root, n => n.tag === 'input')[0];
  search.value = '';
  search.selectionStart = search.selectionEnd = 0;
  search.focus();
  search.keydown({ key: 'ArrowRight', preventDefault() {}, stopPropagation() {} });
  assert.equal(document.activeElement, radioHigh);
  root.keydown({ key: 'ArrowLeft', target: radioHigh, preventDefault() {}, stopPropagation() {} });
  assert.equal(document.activeElement, search);

  // Double-clicking a model picks and closes.
  rows[0].dblclick();
  assert.deepEqual(events.slice(-2), [['pick', 'fast-gpt'], ['close']]);
});
