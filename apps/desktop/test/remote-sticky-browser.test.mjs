//! Verifies server-confirmed draft preferences through the embedded desktop Agent.
import { start, unavailable, until } from './remote/browser.mjs';
import {writeFile} from 'node:fs/promises';
import test from 'node:test';
import assert from 'node:assert/strict';

test('desktop refresh validates remembered model and effort through Rust',{skip:unavailable,timeout:35000},async t=>{
  const {host,home,base,page}=await start(t);
  await writeFile(home+'/codex', `#!/usr/bin/env node
require('node:readline').createInterface({input:process.stdin}).on('line',line=>{
 const {id,method}=JSON.parse(line);
 if(id!=null) console.log(JSON.stringify({jsonrpc:'2.0',id,result:{data:method==='model/list'?[{model:'one'},{model:'two'}]:[]}}));
});`,{mode:0o755});
  await host();
  const tab=await page({viewport:{width:1100,height:790}});
  const commands = [];
  tab.on('websocket', socket => socket.on('framesent', ({payload}) => {
    const {command} = JSON.parse(payload);
    if (command?.type === 'pick') commands.push(command);
  }));
  await tab.goto(base+'#/remote');
  await tab.getByRole('button',{name:/进入 Agent|Open Agent/}).click();
  const frame=tab.frameLocator('iframe');
  tab.on('dialog',dialog=>dialog.accept(home));
  await frame.locator('.workspace-hero button').first().click();
  const chip=frame.locator('.chip-model');
  await chip.click();
  await frame.getByRole('option',{name:'two',exact:true}).click();
  await until(async()=> (await chip.innerText()).includes('two'),'picked second model');
  await chip.click();
  const high = frame.getByRole('radio', { name:'高', exact:true });
  await high.click();
  await until(async()=>tab.evaluate(()=>Object.keys(localStorage).some(key=>key.startsWith('agent-model:')&&JSON.parse(localStorage[key]).effort==='high')),'saved high');
  const verifyReload = async () => {
    commands.length = 0;
    await tab.reload();
    await until(async () => (await chip.innerText()).includes('two'), 'model restored');
    await until(() => commands.length >= 2, 'effort restored');
    assert.deepEqual(commands, [{type:'pick',kind:'model',id:'two'},{type:'pick',kind:'effort',id:'high'}]);
    await chip.click();
    await until(async () => (await high.getAttribute('aria-checked')) === 'true', 'server-confirmed high effort');
  };
  await verifyReload();

  // Rust suppresses duplicate chat frames when the selected model is already the host default.
  async function configure(endpoint, body) {
    const response = await fetch(base + 'api/agents/codex/' + endpoint, {
      method:'POST', headers:{'Content-Type':'application/json'}, body:JSON.stringify(body),
    });
    assert.ok(response.ok, await response.clone().text());
    return response;
  }
  const created = await configure('providers', {
    name:'Local', model_id:'two', base_url:base + 'test-only', api_key:'fixture',
  });
  const {providers} = await created.json();
  await configure('switch', {provider_id:providers.find(p=>p.name==='Local').id, mode:'direct'});
  await verifyReload();
});

test('Codex shows the selected model’s supported efforts and drops stale values when changing models', {skip:unavailable,timeout:35000}, async t => {
  const {host,home,base,page}=await start(t);
  await writeFile(home+'/codex', `#!/usr/bin/env node
const models=[
  {model:'slow',supportedReasoningEfforts:[{reasoningEffort:'low'},{reasoningEffort:'high'}],defaultReasoningEffort:'high'},
  {model:'plain',supportedReasoningEfforts:[]},
];
require('node:readline').createInterface({input:process.stdin}).on('line',line=>{
  const {id,method}=JSON.parse(line);
  if(id!=null) console.log(JSON.stringify({jsonrpc:'2.0',id,result:{data:method==='model/list'?models:[]}}));
});`, {mode:0o755});
  await host();
  const tab=await page({viewport:{width:1100,height:790}});
  await tab.goto(base+'#/remote');
  await tab.getByRole('button',{name:'进入 Agent'}).click();
  const frame=tab.frameLocator('iframe');
  tab.on('dialog',dialog=>dialog.accept(home));
  await frame.locator('.workspace-hero button').first().click();
  const chip=frame.locator('.chip-model');
  const select = async id => {
    await frame.getByRole('option',{name:id,exact:true}).click();
    await until(async()=> (await chip.innerText()).includes(id),'selected '+id);
    await chip.click();
  };
  await chip.click();
  await select('slow');
  const radios=frame.locator('dialog [role=radio]');
  assert.deepEqual(await radios.allTextContents(),['低','高']);
  assert.equal(await radios.last().getAttribute('aria-checked'),'true');
  await radios.first().click();
  await until(async()=> (await chip.innerText()).includes('低'),'low effort');
  if (!await frame.locator('dialog').isVisible()) await chip.click();
  await select('plain');
  assert.equal(await radios.count(),0);
  // Switching from a no-effort model to an effort-capable model must keep the anchored picker open.
  await frame.getByRole('option',{name:'slow',exact:true}).click();
  await until(async()=> (await chip.innerText()).includes('slow'),'selected slow');
  assert.equal(await frame.locator('dialog').isVisible(),true,'picker must stay open when switching from no-effort to effort model');
  await until(async()=> (await radios.count())===2,'effort radios appear');
  assert.equal(await radios.last().getAttribute('aria-checked'),'true');
});
