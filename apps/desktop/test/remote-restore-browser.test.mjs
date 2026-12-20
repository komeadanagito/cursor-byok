//! Checks desktop startup ordering with a delayed host catalog and real Agent UI.
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

let playwright;
try {
  playwright = createRequire(import.meta.url)('playwright');
} catch (error) {
  if (error.code !== 'MODULE_NOT_FOUND') throw error;
}

test('project re-registration never wins over navigation, and submitting a draft replaces the restart target', {
  skip:!playwright && 'requires Playwright', timeout:40000,
}, async t => {
  const browser = await playwright[process.env.ENGINE ?? 'chromium'].launch();
  t.after(()=>browser.close());
  const tab = await browser.newPage({locale:'en-US',viewport:{width:1100,height:740}});
  tab.setDefaultTimeout(5000);
  const errors = [];
  tab.on('pageerror',error=>errors.push(error.message));
  const origin = 'http://127.0.0.1:31007';
  await tab.route('**/*', route => {
    const name = new URL(route.request().url()).pathname.split('/').pop();
    if (!name) return route.fulfill({contentType:'text/html',body:'<!DOCTYPE html>'});
    if (!/^[\w-]+\.(js|css|html)$/.test(name)) return route.abort();
    return route.fulfill({path:fileURLToPath(new URL('../../../crates/remote-client/web/'+name,import.meta.url))});
  });
  await tab.goto(origin);
  await tab.evaluate(()=>{
    localStorage.setItem('agent-projects',JSON.stringify(['/older']));
    localStorage.setItem('agent-last-place',JSON.stringify({
      workspace:'/older',agent:'claude_code',worktree:true,mode:'full-access',branch:'private',
    }));
  });
  const requests = [];
  let created = false;
  let delay = true;
  let release;
  await tab.routeWebSocket('**/ws', socket => {
    const send = data => socket.send(JSON.stringify(data));
    const summary = () => send({type:'overview',cursor:false,reachable:true,
      agents:[{id:'codex',available:true},{id:'claude_code',available:true}],
      workspaces:[
        {id:'/recent',title:'Recent',chats:[{id:'other',label:'Existing thread',state:'idle',agent:'codex',updatedAt:300}]},
        ...created ? [{id:'/older',title:'Older',chats:[{id:'created',label:'Promoted thread',state:'idle',agent:'codex',updatedAt:100}]}] : [],
      ]});
    const chat = (session,draft,agent) => send({
      type:'chat',session,draft,agent,open:true,from:0,asked:[],mode:'default',rows:session?[{key:'m',kind:'human',text:session}]:[],
    });
    summary();
    const replies = [];
    let blocked = false;
    socket.onMessage(payload=>{
      const request = JSON.parse(payload);
      requests.push(request);
      const {draft,attach,command} = request;
      if (draft) return chat(null,draft.workspace,draft.agent);
      if (attach) return chat(attach,null,'codex');
      if (!command) return;
      if (command.type==='add_project') {
        const finish = () => {
          send({type:'done',workspace:command.path});
          blocked = false;
          for (const reply of replies) send(reply);
        };
        if (!delay) return finish();
        blocked = true;
        release = finish;
      } else if (command.type==='send') {
        created = true;
        send({type:'done',session:'created'});
        chat('created',null,'codex');
        summary();
      } else {
        const reply = {type:'checkpoints',items:[]};
        if (blocked) replies.push(reply);
        else send(reply);
      }
    });
  });
  const place = () => tab.evaluate(()=>JSON.parse(localStorage.getItem('agent-last-place')));
  const use = tab.locator('.chip-agent');
  const existing = tab.locator('.thread-main').filter({hasText:'Existing thread'});
  await tab.goto(origin+'/__byok-api__/api/remote/agent/index.html');
  await existing.waitFor();
  assert.deepEqual(requests,[{command:{type:'add_project',path:'/older'}}]);
  release();
  await use.waitFor();
  assert.deepEqual(requests.at(-1),{draft:{workspace:'/older',agent:'claude_code'}});
  await use.click();
  await tab.locator('dialog').getByText('Codex',{exact:true}).click();
  await tab.waitForFunction(()=>document.querySelector('.chip-agent')?.textContent.includes('Codex'));
  assert.deepEqual(await place(),{workspace:'/older',agent:'codex'});
  const input = tab.locator('#composer textarea');
  await input.fill('Do not auto-send');
  delay = false;
  await tab.reload();
  await use.waitFor();
  assert.equal(await input.inputValue(),'Do not auto-send');
  assert.equal(requests.filter(item=>item.command?.type==='send').length,0);
  await tab.setViewportSize({width:390,height:770});
  await tab.locator('#chat.draft .draft-heading').waitFor();
  await tab.evaluate(()=>{
    const transition = document.startViewTransition?.bind(document);
    window.dockFrames = [];
    document.startViewTransition = update => {
      const name = () => getComputedStyle(document.querySelector('#composer')).viewTransitionName;
      const dock = () => {
        window.dockFrames.push([name(), document.querySelector('#chat').classList.contains('draft')]);
        update();
        window.dockFrames.push([name(), document.querySelector('#chat').classList.contains('draft')]);
      };
      return transition ? transition(dock) : {finished:Promise.resolve().then(dock)};
    };
  });
  await tab.locator('#composer button[type=submit]').click();
  await tab.locator('#transcript .human').waitFor();
  assert.deepEqual(await tab.evaluate(()=>window.dockFrames),[['t3-mobile-composer',true],['t3-mobile-composer',false]]);
  await tab.waitForFunction(()=>!document.documentElement.dataset.mobileComposerRouteTransition);
  await tab.setViewportSize({width:1100,height:740});
  assert.deepEqual(await place(),{workspace:'/older',agent:'codex',session:'created'});
  await tab.reload();
  await tab.locator('#transcript .human').waitFor();
  assert.equal(await tab.locator('#transcript .human').innerText(),'created');
  await tab.keyboard.press(await tab.evaluate(() => /Mac/.test(navigator.platform)) ? 'Meta+n' : 'Control+n');
  await use.waitFor();
  assert.deepEqual(await place(),{workspace:'/older',agent:'codex'});
  delay = true;
  await tab.reload();
  await existing.click();
  await tab.locator('#transcript .human').waitFor();
  release();
  await tab.reload();
  await existing.waitFor();
  release();
  await tab.locator('#transcript .human').waitFor();
  assert.equal(await tab.locator('#transcript .human').innerText(),'other');
  assert.equal(requests.filter(item=>item.command?.type==='send').length,1);

  // Even a paired browser sharing the host origin must stay on its own home view.
  const desktopSelection = await place();
  const start = requests.length;
  await tab.evaluate(()=>{
    const id = location.host + '/phone/index.html';
    localStorage.setItem('cursor-byok-remote-computers:'+id,JSON.stringify({list:[{id,token:'fixture'}]}));
  });
  await tab.setViewportSize({width:390,height:770});
  await tab.goto(origin+'/phone/index.html');
  await existing.waitFor();
  await existing.click();
  await tab.locator('#transcript .human').waitFor();
  await tab.reload();
  await existing.waitFor();
  assert.equal(await tab.locator('body').getAttribute('data-view'),'home');
  assert.deepEqual(requests.slice(start).filter(request=>request.attach || request.draft || request.command?.type==='add_project'),[{attach:'other'}]);
  assert.deepEqual(await place(),desktopSelection);
  assert.deepEqual(errors,[]);
});
