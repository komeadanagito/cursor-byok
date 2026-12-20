//! Exercises Portuguese pairing, model selection and queue actions in the narrowest supported workspace.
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

test('the Portuguese workspace fits its phone pairing card, model controls and queued image editor at 320 px', {
  skip:!playwright && 'requires Playwright', timeout:30000,
}, async t => {
  const browser = await playwright[process.env.ENGINE ?? 'chromium'].launch();
  t.after(() => browser.close());
  const page = await browser.newPage({locale:'pt-BR', hasTouch:true, isMobile:true, reducedMotion:'reduce',
    viewport:{width:320,height:650}});
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  page.setDefaultTimeout(4000);
  await page.route('**/*', route => {
    const path = new URL(route.request().url()).pathname;
    const name = path.split('/').pop() || 'index.html';
    if (path.endsWith('/api/pair')) return route.fulfill({json:{token:'granted'}});
    if (!/^[\w-]+\.(js|css|html)$/.test(name)) return route.abort();
    return route.fulfill({path:fileURLToPath(new URL('../../../crates/remote-client/web/'+name,import.meta.url))});
  });
  await page.routeWebSocket('**/ws', socket => {
    const send = data => socket.send(JSON.stringify(data));
    send({type:'overview', cursor:true, reachable:true, agents:[], workspaces:[{id:'/demo',title:'Exemplo',cursor:true,
      chats:[{id:'one',label:'Verificar interface',state:'idle',agent:'codex',updatedAt:Date.now()}]}]});
    const setting = (ids, now) => ({now, label:now, items:ids.map(id=>({id,label:id}))});
    socket.onMessage(data => {
      const {attach,command} = JSON.parse(data);
      if (attach) send({type:'chat', session:attach, agent:'codex', open:true, model:'GPT-5', from:0, asked:[], rows:[],
        queuePaused:true, queued:[{id:'1',text:'Tarefa',images:2}],
        tuning:{effort:setting(['low','medium','high','xhigh'],'xhigh'),context:setting(['64k','128k','256k','1024k'],'1024k')}});
      if (command?.type === 'menu') send({type:'menu', items:[{id:'gpt-5', label:'GPT-5'}]});
      else if (command) send({type:command.type==='checkpoint_list'?'checkpoints':'done',items:[]});
    });
  });
  await page.goto('http://127.0.0.1:31007/m/test/');
  const request = page.getByRole('button',{name:'Solicitar acesso'});
  await request.waitFor();
  assert.equal(await page.locator('html').getAttribute('lang'),'pt-BR');
  await t.test('the card and wordmark stay inside the phone screen', async () => {
    const card = await page.locator('.gate-card').boundingBox();
    const mark = await page.locator('.gate-brand .q-wordmark').boundingBox();
    assert.ok(card.x + card.width <= 320 - card.x + 1, JSON.stringify(card));
    assert.ok(mark.x > card.x && mark.x + mark.width < card.x + card.width, JSON.stringify(mark));
  });
  await request.click();
  await page.locator('.thread-main:visible').first().click();
  await page.locator('.chip-model').click();
  const search = page.getByRole('combobox');
  await search.waitFor();
  await t.test('the model search prompt fits beside the selection and close buttons', async () => {
    assert.ok(await search.evaluate(input => {
      const ctx = document.createElement('canvas').getContext('2d');
      const style = getComputedStyle(input);
      ctx.font = style.fontSize + ' ' + style.fontFamily;
      return ctx.measureText(input.placeholder).width <= input.clientWidth;
    }));
  });
  await t.test('selected context and effort are both visible without horizontal scrolling', async () => {
    const chosen = page.getByRole('radio',{checked:true});
    assert.equal(await chosen.count(),2);
    await page.waitForFunction(() => {
      const choices = document.querySelectorAll('.tune [role=radio][aria-checked=true]');
      return choices.length === 2 && Array.from(choices).every(button => {
        const row = button.parentElement.getBoundingClientRect();
        const cell = button.getBoundingClientRect();
        return cell.left >= row.left - 1 && cell.right <= row.right + 1;
      });
    });
  });
  await page.getByRole('button',{name:'Fechar',exact:true}).click();
  await page.getByRole('button',{name:'Editar mensagem na fila'}).click();
  await page.getByRole('button',{name:/Salvar/}).waitFor();
  await t.test('queue actions fit beside the image count on a single line', async () => {
    assert.ok(await page.locator('#queued').evaluate(el => el.scrollWidth <= el.clientWidth));
    const actions = page.locator('.queue-editor-actions button');
    assert.equal(await actions.count(),2);
    assert.ok(await actions.evaluateAll(buttons => buttons.every(button => {
      const range = document.createRange();
      range.selectNodeContents(button);
      return range.getClientRects().length === 1;
    })));
  });
  await t.test('desktop language switches keep every queue, image, file and timeline label and formatter', async () => {
    const labels = () => page.evaluate(async () => {
      const {queueCopy} = await import('./queuedCopy.js');
      const {imageWords} = await import('./images.js');
      const {fileWords} = await import('./suggestions.js');
      const {words} = await import('./timelineCopy.js');
      return [queueCopy,imageWords,fileWords,words].map(group => Object.fromEntries(
        Object.entries(group).map(([key, value]) => [key, typeof value === 'function' ? value.length : typeof value]),
      ));
    });
    const phone = await labels();
    for (const [lang,expected,settings] of [
      ['zh-CN','zh-CN','设置'], ['en-US','en','Settings'], ['pt-BR','pt-BR','Configurações'],
    ]) {
      await page.goto('http://127.0.0.1:31007/__byok-api__/api/remote/agent/index.html?lang=' + lang);
      await page.locator('.thread-main:visible').first().waitFor();
      assert.equal(await page.locator('html').getAttribute('lang'),expected);
      assert.equal(await page.locator('#settings-title').textContent(),settings);
      assert.deepEqual(await labels(),phone);
    }
  });
  assert.deepEqual(errors,[]);
});
