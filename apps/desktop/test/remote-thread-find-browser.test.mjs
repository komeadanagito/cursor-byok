//! Exercises thread search against the shared WebView and a local conversation stream.
import test from 'node:test';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';

let playwright;
try {
  playwright = createRequire(import.meta.url)('playwright');
} catch (error) {
  if (error.code !== 'MODULE_NOT_FOUND') throw error;
}

test('thread find preserves Markdown, stream position, IME input and original clipboard text', {
  skip: !playwright && 'requires Playwright', timeout:40000,
}, async t => {
  const browser = await playwright[process.env.ENGINE ?? 'chromium'].launch();
  t.after(() => browser.close());
  const errors = [];
  for (const width of [1150, 350]) {
    const page = await browser.newPage({ viewport:{width,height:760}, locale:'en-US', hasTouch:width<760,
      colorScheme:width < 760 ? 'dark' : 'light', reducedMotion:'reduce' });
    page.setDefaultTimeout(4500);
    page.on('pageerror',error => errors.push(error.message));
    await page.addInitScript(() => {
      Object.defineProperty(navigator,'clipboard',{value:{writeText:async text => { window.copied = text; }}});
    });
    await page.route('**/*', route => {
      const name = new URL(route.request().url()).pathname.split('/').pop();
      if (!/^[\w-]+\.(js|css|html)$/.test(name)) return route.abort();
      return route.fulfill({path:fileURLToPath(new URL('../../../crates/remote-client/web/'+name,import.meta.url))});
    });
    const rows = [
      {key:'first',kind:'human',text:'Alpha beta'},
      ...Array.from({length:300},(_,i) => ({key:String(i),kind:'human',text:'Line '+i})),
      {key:'last',kind:'assistant',text:'Alpha **beta**',blocks:[{kind:'text',runs:[{text:'Alpha '},{text:'beta',style:'strong'}]}]},
    ];
    let append;
    await page.routeWebSocket('**/ws', socket => {
      const send = data => socket.send(JSON.stringify(data));
      send({type:'overview',cursor:true,reachable:true,agents:[],workspaces:[{id:'/demo',title:'demo',cursor:true,
        chats:[{id:'one',label:'Thread',state:'idle',agent:'cursor'}]}]});
      socket.onMessage(message => {
        const {attach,draft,command} = JSON.parse(message);
        if (command) return send({type:command.type==='checkpoint_list'?'checkpoints':'done',items:[]});
        if (!attach && !draft) return;
        const chat = { type:'chat',session:attach??null,draft:draft?.workspace??null,open:true,asked:[],from:0 };
        send({...chat,rows:attach?rows:[]});
        if (attach) append = (extra = 0) => send({...chat,from:rows.length,rows:[
          {key:'new',kind:'human',text:'alpha beta'},
          ...Array.from({length:extra},(_,i)=>({key:'more'+i,kind:'human',text:'Update '+i})),
        ]});
      });
    });
    await page.goto('http://127.0.0.1:31007/__byok-api__/api/remote/agent/index.html');
    await page.locator('.thread-main:visible').first().click();
    await page.locator('#transcript strong').waitFor();
    const shortcut = await page.evaluate(()=>/Mac/.test(navigator.platform)) ? 'Meta+f' : 'Control+f';
    if (width < 760) {
      await page.locator('#chats').click();
      await page.getByRole('button',{name:'Find in thread'}).click();
    } else await page.keyboard.press(shortcut);
    const field = page.locator('.thread-find input');
    await field.fill('alpha beta');
    const count = page.locator('.find-count');
    await page.getByText('2/2',{exact:true}).first().waitFor({state:'attached'});
    assert.equal(await count.textContent(),'2/2');
    assert.equal(await field.evaluate(()=>String([...CSS.highlights.get('t3-thread-find-active')][0])),'Alpha beta');
    await page.locator('#transcript .prose .message-copy').click();
    assert.equal(await page.evaluate(()=>window.copied),'Alpha **beta**');
    await field.focus();
    for (const key of ['Enter','Escape']) await field.dispatchEvent('keydown',{key,isComposing:true});
    assert.equal(await count.textContent(),'2/2');
    await field.press('Enter');
    assert.equal(await count.textContent(),'1/2');
    const scroll = page.locator('#scroll');
    assert.ok(await scroll.evaluate(el=>el.scrollTop < 50));
    append();
    await page.waitForFunction(()=>document.querySelector('.find-count').textContent==='1/3');
    assert.ok(await scroll.evaluate(el=>el.scrollTop < 50));
    await field.press('Shift+Enter');
    assert.equal(await count.textContent(),'3/3');
    append(35);
    await page.getByText('Update 34',{exact:true}).waitFor({state:'attached'});
    await page.waitForFunction(()=>String([...CSS.highlights.get('t3-thread-find-active')][0])==='alpha beta');
    assert.ok(await page.evaluate(() => {
      const rect = [...CSS.highlights.get('t3-thread-find-active')][0].getBoundingClientRect();
      const scroll = document.querySelector('#scroll').getBoundingClientRect();
      return rect.top >= scroll.top && rect.bottom <= scroll.bottom;
    }), 'streaming must not pull a reader away from the selected result');
    await field.fill('no such match');
    assert.equal(await count.textContent(),'0/0');
    assert.equal(await page.getByRole('button',{name:'Next match'}).isDisabled(),true);
    assert.ok(await field.evaluate(el=>el.closest('.thread-find').scrollWidth<=el.closest('.thread-find').clientWidth));
    await field.press('Escape');
    assert.equal(await field.isVisible(),false);
    assert.equal(await page.evaluate(()=>CSS.highlights.has('t3-thread-find-active')),false);
    await page.close();
  }
  assert.deepEqual(errors,[]);
});
