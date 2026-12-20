//! The Agent work area keeps its own history and adapts to available space.
import test from 'node:test';
import assert from 'node:assert/strict';
import { WorkspaceHistory, sidebarDrag, sidebarWidth, workspaceShortcut } from '../../../crates/remote-client/web/navigation.js';

test('submitting the first prompt replaces the draft entry and Back never reopens it', () => {
  const history = new WorkspaceHistory();
  const a = {session:'one'}, b = {session:'two'}, c = {session:'three'};
  history.visit(a);
  history.visit({draft:'workspace',agent:'codex'});
  history.replace(b);
  history.visit({session:'two'});
  assert.equal(history.can('forward'),false);
  assert.equal(history.move('back').session,'one');
  assert.equal(history.move('back'),null);
  assert.equal(history.move('forward').session,'two');
  history.move('back');
  history.visit(c);
  assert.equal(history.move('forward'),null);
  assert.equal(history.move('back'),a);
  history.clear();
  assert.equal(history.move('forward'),null);
  assert.equal(history.can('back'),false);
});

test('navigation skips removed conversations and distinguishes two agents in one project', () => {
  const history = new WorkspaceHistory();
  for (const place of [{draft:'a',agent:'codex'},{draft:'a',agent:'claude_code'},{session:'lost'},{session:'active'}]) history.visit(place);
  const present = p => p.session !== 'lost';
  assert.equal(history.move('back',present).agent,'claude_code');
  assert.equal(history.move('back',present).agent,'codex');
  assert.equal(history.move('forward',present).agent,'claude_code');
  assert.equal(history.move('forward',present).session,'active');
});

test('sidebar keeps room for the conversation and only a deliberate drag closes it', () => {
  assert.equal(sidebarWidth(NaN,1400),256);
  assert.equal(sidebarWidth(80,1200),256);
  assert.equal(sidebarWidth(385,1440),385);
  assert.ok(sidebarWidth(500,760)<=300);
  assert.equal(sidebarDrag(64,1400).collapsed,false);
  assert.equal(sidebarDrag(63,1400).collapsed,true);
  assert.equal(sidebarDrag(202,1000).width,256);
});

test('T3 workspace shortcuts respect IME, modifiers, repeated keys and system navigation', () => {
  const mod = {ctrlKey:true,key:'b',code:'KeyB'};
  assert.equal(workspaceShortcut(mod,false),'sidebar');
  assert.equal(workspaceShortcut({...mod,isComposing:true},false),null);
  assert.equal(workspaceShortcut({...mod,repeat:true},false),null);
  assert.equal(workspaceShortcut({...mod,altKey:true},false),'panel');
  assert.equal(workspaceShortcut({metaKey:true,key:'k',code:'KeyK'},true),'palette');
  assert.equal(workspaceShortcut({metaKey:true,altKey:true,key:'n',code:'KeyN'},true),'scratch');
  assert.equal(workspaceShortcut({metaKey:true,shiftKey:true,code:'KeyO'},true),'new');
  assert.equal(workspaceShortcut({metaKey:true,code:'BracketLeft'},true),'back');
  assert.equal(workspaceShortcut({metaKey:true,shiftKey:true,code:'BracketLeft'},true),'previous');
  assert.equal(workspaceShortcut({ctrlKey:true,shiftKey:true,key:'Tab'},true),'previous');
  assert.equal(workspaceShortcut({ctrlKey:true,key:'Tab'},false),'next');
  assert.equal(workspaceShortcut({ctrlKey:true,code:'KeyN'},true),null);
});

test('the command palette searches projects and threads, with > restricting results to actions', async () => {
  const {paletteResults} = await import('../../../crates/remote-client/web/palette.js');
  const groups = [
    {group:'actions',items:[{title:'New thread'},{title:'Settings'}]},
    {group:'threads',items:[{title:'New thread'},{title:'Thread for API',terms:['Codex','API']} ]},
    {group:'projects',items:[{title:'Café'},{title:'测试项目'}]},
  ];
  const search = query => paletteResults(groups,query).map(({group,title})=>[group,title]);
  assert.deepEqual(search('new'),[['actions','New thread'],['threads','New thread']]);
  assert.deepEqual(search('>new'),[['actions','New thread']]);
  assert.deepEqual(search('>'),[['actions','New thread'],['actions','Settings']]);
  assert.deepEqual(search('  cafe  '),[['projects','Café']]);
  assert.deepEqual(search('测试'),[['projects','测试项目']]);
  assert.deepEqual(search('codex'),[['threads','Thread for API']]);
  assert.deepEqual(search('>codex'),[]);
});

test('only the first submission moves the composer and reduced motion never measures a frame', async t => {
  const {draftTransition} = await import('../../../crates/remote-client/web/transition.js');
  const before = globalThis.matchMedia;
  t.after(() => { globalThis.matchMedia = before; });
  let reduced = false;
  globalThis.matchMedia = () => ({matches:reduced});
  const classes = new Set(['draft']);
  const chat={classList:{contains: k => classes.has(k),toggle: (k,v) => v? classes.add(k):classes.delete(k)}};
  const moves=[];
  let top=40, measured=0;
  const composer={animate: frames => moves.push(frames),getBoundingClientRect:()=>{measured++;return {top}}};
  const finish=draftTransition(chat,composer,false,true);
  assert.equal(classes.has('draft'),false);
  top=410;
  finish();
  draftTransition(chat,composer,false,true);
  assert.equal(moves.length,1);
  assert.equal(moves[0][0].transform,'translateY(-370px)');
  reduced=true;
  classes.add('draft');
  draftTransition(chat,composer,false,true);
  assert.equal(measured,2);
  assert.equal(classes.has('draft'),false);
});

test('the Git panel uses a sheet at T3’s breakpoint and leaves enough space beside chat', async () => {
  const {panelLayout} = await import('../../../crates/remote-client/web/inspector.js');
  assert.equal(panelLayout(980,0,512).sheet,true);
  assert.equal(panelLayout(1180,256,null).sheet,false);
  assert.equal(panelLayout(1100,460,450).sheet,true);
  const layout = panelLayout(1220,260,860);
  assert.ok(layout.width+260+416<=1220);
  assert.equal(panelLayout(1400,256,469).width,469);
  assert.equal(panelLayout(1400,256,160).width,320);
  assert.equal(panelLayout(1400,256,400,true).width,1144);
  assert.equal(panelLayout(1366,256,NaN).width,panelLayout(1366,256,null).width);
});

test('anchored popover positioning flips above/below, aligns start/end, and clamps within 8px of viewport edges', async () => {
  const { computePopoverPosition } = await import('../../../crates/remote-client/web/popover.js');
  const vp = { width: 1200, height: 800 };
  // Above composer chip (side=top, align=end)
  const above = computePopoverPosition(
    { left: 700, right: 860, top: 720, bottom: 748, width: 160, height: 28 },
    { width: 552, height: 346 },
    vp,
    { side: 'top', align: 'end', offset: 6, margin: 8 },
  );
  assert.equal(above.left, 860 - 552);
  assert.equal(above.top, 720 - 6 - 346);
  assert.equal(above.side, 'top');
  assert.ok(above.originY >= 340);

  // Near top edge with preferred side=top flips to bottom
  const flippedDown = computePopoverPosition(
    { left: 20, right: 120, top: 12, bottom: 40, width: 100, height: 28 },
    { width: 240, height: 200 },
    vp,
    { side: 'top', align: 'start', offset: 6, margin: 8 },
  );
  assert.equal(flippedDown.side, 'bottom');
  assert.equal(flippedDown.top, 46);
  assert.equal(flippedDown.left, 20);

  // Near right edge clamps within 8px margin
  const clampedRight = computePopoverPosition(
    { left: 1150, right: 1190, top: 20, bottom: 48, width: 40, height: 28 },
    { width: 240, height: 180 },
    vp,
    { side: 'bottom', align: 'start', offset: 6, margin: 8 },
  );
  assert.equal(clampedRight.left, vp.width - 240 - 8);
  assert.ok(clampedRight.top >= 8 && clampedRight.top + 180 <= vp.height - 8);
});

test('the panel toggle and maximize bindings do not consume unrelated option shortcuts', () => {
  assert.equal(workspaceShortcut({metaKey:true,altKey:true,code:'KeyB'},true),'panel');
  assert.equal(workspaceShortcut({metaKey:true,altKey:true,code:'KeyE'},true),'maximize');
  assert.equal(workspaceShortcut({metaKey:true,altKey:true,code:'KeyD'},true),null);
});

test('refreshing or changing the selected file never renders an older diff under a newer filename', async () => {
  const {createGitPanel} = await import('../../../crates/remote-client/web/diff.js');
  const original = globalThis.document;
  const el = tag => ({tag,children:[],dataset:{},style:{},setAttribute(k,v){this[k]=v},addEventListener(k,v){this[k]=v},
    append(...rows){this.children.push(...rows)},replaceChildren(...rows){this.children=rows}});
  globalThis.document={createElement:el,createElementNS:(_,tag)=>el(tag)};
  const all = node => [node,...(node?.children??[]).flatMap(all)];
  try {
    const loads = [];
    const status = {type:'git_status',status:{isRepo:true,branch:'topic',files:[{path:'first',status:'M'},{path:'second',status:'M'}]}};
    const panel = createGitPanel({run:async cmd => cmd.type==='git_status'? status:cmd.type==='checkpoint_list'? {type:'checkpoints'}:new Promise(resolve=>loads.push(resolve))});
    const refreshed = panel.refresh();
    await new Promise(resolve=>setImmediate(resolve));
    const buttons = all(panel.root).filter(node=>node.className==='git-file');
    const second = buttons.at(-1).click();
    loads.at(-1)({type:'git_diff',diff:'+second diff'});
    await second;
    loads[0]({type:'git_diff',diff:'+first diff'});
    await refreshed;
    assert.ok(all(panel.root).includes('+second diff\n'));
    assert.ok(!all(panel.root).includes('+first diff\n'));
  } finally { globalThis.document=original; }
});

test('a mobile view transition owns the composer without a second translation', async t => {
  const {draftTransition} = await import('../../../crates/remote-client/web/transition.js');
  const previous=globalThis.matchMedia;
  t.after(()=>{globalThis.matchMedia=previous;});
  globalThis.matchMedia=()=>({matches:false});
  let draft=true;
  const chat={
    ownerDocument:{documentElement:{dataset:{mobileComposerRouteTransition:'true'}}},
    classList:{contains:()=>draft,toggle:(_,v)=>draft=v},
  };
  const composer={animate(){assert.fail('double animation');},getBoundingClientRect(){assert.fail('unnecessary layout');}};
  assert.equal(draftTransition(chat,composer,false,true),undefined);
  assert.equal(draft,false);
});
