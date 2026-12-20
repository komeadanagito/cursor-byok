//! Exercises the browser, both Rust binaries, signed enrollment and phone approval as one user flow.
import assert from 'node:assert/strict';
import { existsSync } from 'node:fs';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import test from 'node:test';
import { relay, start, unavailable, until } from './remote/browser.mjs';
import { authenticate, button, network, pair } from './remote/relay.mjs';

async function attach(phone) {
  const picker = phone.waitForEvent('filechooser');
  await phone.locator('#composer .chip-add').click();
  await button(phone,'添加图片').click();
  const image = new URL('../src-tauri/icons/128x128.png',import.meta.url);
  await (await picker).setFiles(fileURLToPath(image));
  await phone.locator('.image-thumb').waitFor();
}

test('a paired phone can preview files, queue images, approve, reconnect and erase its local draft on remote unlink', {
  skip:unavailable || (!existsSync(relay) && 'build queryone-remote-relay'), timeout:120000,
},async t=>{
  const env=await start(t);
  const {home,base,host,page,status,stop}=env;
  const {origin,boot,project}=await network(t,env);
  const first=await boot();
  await host();
  const desk=await page({viewport:{width:1100,height:880}});
  const phone=await page({viewport:{width:390,height:844},isMobile:true,hasTouch:true});
  const alerts = [];
  phone.on('websocket', socket => socket.on('framereceived', ({payload}) => {
    if (typeof payload !== 'string' || !payload.startsWith('{')) return;
    const frame = JSON.parse(payload);
    if (frame.type === 'overview') alerts.push(...(frame.alerts ?? []));
  }));
  await desk.goto(base+'#/remote');
  await pair(desk,phone,origin,status);

  await writeFile(join(project,'测试 file #1.md'),'<script>text</script>');
  await phone.locator('.workspace-hero button').first().click();
  await phone.locator('.project-form input').fill(project);
  await phone.locator('.project-form button').click();
  const input=phone.locator('#composer textarea');
  const submit=phone.locator('#composer button[type=submit]');
  const driver=phone.locator('dialog').getByText('Codex',{exact:true});
  await driver.or(input).filter({visible:true}).first().waitFor();
  if (await driver.isVisible()) await driver.click();
  await input.fill('看，@测试');
  await phone.locator('#suggestions .preview').click();
  const preview = phone.locator('.file-preview pre');
  await preview.waitFor();
  assert.equal(await preview.textContent(),'<script>text</script>');
  assert.equal(await preview.locator('script').count(),0);
  await phone.locator('.file-preview-tools button').click();
  assert.match(await input.inputValue(),/看，\[测试 file #1\.md\].*file%20%231\.md/u);

  await input.fill('initial');
  await attach(phone);
  await submit.click();
  await phone.getByText('Working').first().waitFor();
  const queued=phone.locator('#queued');
  const rows=queued.locator('li[data-queue-id]');
  const put = async text=>{
    await input.fill(text);
    await submit.click();
    await queued.getByText(text,{exact:true}).waitFor();
  };
  await attach(phone);
  await put('first');
  await put('second');
  await put('remove');
  await button(rows.last(),'移出队列').click();
  await queued.getByText('remove',{exact:true}).waitFor({state:'detached'});
  await button(rows.first(),'编辑待发送消息').click();
  await queued.locator('textarea').fill('edited');
  await button(queued,'保存修改').click();
  await queued.getByText('edited',{exact:true}).waitFor();
  await button(rows.nth(1),'上移').click();
  await rows.first().getByText('second',{exact:true}).waitFor();
  const calls=async()=> (await readFile(join(home,'calls.jsonl'),'utf8')).trim().split('\n').map(row=>JSON.parse(row));
  assert.deepEqual(await calls(),[{text:'initial',images:1}]);

  await input.fill('message to restore');
  await phone.reload();
  await phone.locator('.thread-main').first().click();
  await rows.first().getByText('second',{exact:true}).waitFor();
  assert.equal(await input.inputValue(),'message to restore');
  await input.fill('');
  assert.deepEqual(alerts,[]);
  await writeFile(join(home,'ready'),'');
  await phone.locator('#asked .go').waitFor();
  await until(() => alerts.some(row => row.phase === 'waiting_for_approval'),'new approval alert');
  assert.equal(alerts.filter(row => row.phase === 'waiting_for_approval').length,1);
  assert.equal(alerts[0].session,'codex:browser-test');
  await phone.locator('#asked .go').click();
  await phone.getByText('Received edited').first().waitFor();
  await queued.waitFor({state:'hidden'});
  await attach(phone);
  await submit.click();
  await phone.getByText('Received picture').first().waitFor();
  assert.equal(await phone.locator('.image-count').count(),3);
  assert.deepEqual(await calls(),[
    {text:'initial',images:1}, {text:'second',images:0}, {text:'edited',images:1}, {text:'',images:1},
  ]);
  await until(() => alerts.some(row => row.phase === 'completed'),'completion alert');
  await input.fill('temporary-remote-draft');
  await stop(first);
  await boot();
  await until(async()=> (await status()).devices[0]?.online,'paired phone after relay restart',22000);
  await phone.reload();
  await phone.locator('.thread-main').first().click();
  await phone.getByText('Received picture').first().waitFor();
  assert.equal(await input.inputValue(),'temporary-remote-draft');

  const account=await page({viewport:{width:1100,height:880}});
  await account.goto(origin);
  await authenticate(account);
  await account.locator('[data-action=unlink]').first().click();
  await account.locator('dialog input[type=password]').fill('local-test');
  await account.locator('dialog button[type=submit]').click();
  await account.locator('dialog input[autocomplete=one-time-code]').fill('123456');
  await account.locator('dialog button[type=submit]').click();
  await account.locator('.empty-computers').waitFor();
  await phone.locator('#gate a[href="/"]').waitFor();
  assert.equal(await phone.evaluate(()=>JSON.stringify(sessionStorage).includes('temporary-remote-draft')),false);
  assert.equal(await phone.locator('#transcript').textContent(),'');
  await until(async()=> !(await status()).web_tunnel.bound,'unlinked host');
});

test('a browser can opt into task alerts for only its current machine and turn them off', {
  skip: unavailable || !existsSync(relay) || process.env.ENGINE === 'webkit', timeout:80000,
}, async t => {
  const env=await start(t);
  const { origin,boot }=await network(t,env);
  await boot();
  await env.host();
  const desk=await env.page({viewport:{width:1100,height:880}});
  const phone=await env.page({viewport:{width:390,height:844},isMobile:true,hasTouch:true,permissions:['notifications']});
  // Headless macOS returns denied from Notification.permission even after
  // Playwright grants the site permission. Only the OS decision is simulated.
  await phone.addInitScript(() => Object.defineProperty(Notification,'permission',{get:()=> 'granted'}));
  await desk.goto(env.base+'#/remote');
  await pair(desk,phone,origin,env.status);
  const settings=phone.locator('#tabs button[data-tab=settings]');
  await settings.click();
  const master=phone.getByRole('switch',{name:/浏览器通知/});
  const needed=phone.getByRole('switch',{name:/仅在需要处理时/});
  assert.equal(await master.getAttribute('aria-checked'),'false');
  assert.equal(await phone.evaluate(async()=> (await navigator.serviceWorker.getRegistrations()).length),0);
  await master.click();
  await needed.click();
  assert.equal(await needed.getAttribute('aria-checked'),'true');
  const scope=await phone.evaluate(async()=> (await navigator.serviceWorker.ready).scope);
  assert.equal(scope,phone.url());
  const manifest = await phone.evaluate(async () => {
    const url = document.querySelector('link[rel="manifest"]').href;
    const data = await (await fetch(url)).json();
    return [new URL(data.start_url, url).href, new URL(data.scope, url).href];
  });
  assert.deepEqual(manifest,[scope,scope]);
  await phone.reload();
  await settings.click();
  assert.equal(await needed.getAttribute('aria-checked'),'true');
  await master.click();
  assert.equal(await master.getAttribute('aria-checked'),'false');
  await needed.waitFor({state:'hidden'});
});

test('a background host-request link refresh never disables the enable dialog or drops enabling remote control', {
  skip: unavailable, timeout: 40000,
}, async t => {
  const { base, host, page } = await start(t);
  await host();
  const desk = await page({ viewport: { width: 1100, height: 880 } });
  const origin = 'http://127.0.0.1:41234';
  const snapshot = (enabled, bound) => ({
    enabled,
    web_tunnel: {
      server_url: origin,
      email: bound ? 'test@example.invalid' : '',
      machine_id: bound ? 'machine-1' : '',
      bound,
      connected: enabled && bound,
      url: enabled && bound ? origin + '/m/machine-1' : null,
      phase: enabled && bound ? 'connected' : bound ? 'disabled' : 'unbound',
      attempt: 0,
      retry_at_ms: null,
      reachability: { status: 'unreachable', cause: enabled ? null : 'connector_not_running', checked_at_ms: null },
      public_url: origin,
    },
    cursor: false,
    agents: [],
    devices: [],
    approvals: [],
    pairing: null,
    error: null,
  });
  let requestStatus = 'pending';
  let serverEnabled = false;
  let linkedDelivered = false;
  let holdAfterLinked = false;
  let releaseHeldGet;
  t.after(() => releaseHeldGet?.());
  let heldGetStarted;
  const heldGetPromise = new Promise(resolve => { heldGetStarted = resolve; });
  const puts = [];
  await desk.route('**/__byok-api__/api/remote/environments', route =>
    route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ supported: true, environments: [] }) }));
  await desk.route('**/__byok-api__/api/remote/web-tunnel/host-request', route => {
    if (requestStatus === 'linked') linkedDelivered = true;
    return route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({
        request: {
          request_id: 'hr_race_test',
          code: requestStatus === 'linked' ? '' : '12AB-CD34',
          server_url: origin,
          email: 't***@example.invalid',
          status: requestStatus,
          expires_at_ms: Date.now() + 600_000,
        },
      }),
    });
  });
  await desk.route('**/__byok-api__/api/remote', async route => {
    const req = route.request();
    if (req.method() === 'PUT') {
      const body = JSON.parse(req.postData());
      puts.push(body);
      serverEnabled = Boolean(body.enabled);
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify(snapshot(serverEnabled, true)),
      });
      return;
    }
    if (holdAfterLinked && linkedDelivered) {
      holdAfterLinked = false;
      heldGetStarted();
      await new Promise(resolve => { releaseHeldGet = resolve; });
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify(snapshot(false, true)),
      });
      return;
    }
    await route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify(snapshot(serverEnabled, requestStatus === 'linked')),
    });
  });

  await desk.goto(base + '#/remote');
  await desk.locator('[data-host-request-status=pending] [data-host-code]').waitFor();
  await desk.getByRole('switch', { name: '开启手机遥控' }).click();
  const confirm = button(desk, '开启');
  await confirm.waitFor();

  // Let HostRequest's own 2.5s poll observe `linked` and trigger its post-link
  // GET /api/remote, holding that GET open so the race window is deterministic.
  requestStatus = 'linked';
  holdAfterLinked = true;
  await heldGetPromise;

  // The automatic post-link refresh must NOT mark the page busy or disable the open dialog.
  assert.equal(await confirm.isVisible(), true, 'confirm button must stay labeled 开启, not 处理中…');
  assert.equal(await confirm.isEnabled(), true, 'confirm button must remain enabled during background refresh');
  await confirm.click();
  await until(() => puts.length === 1, 'PUT /api/remote sent while background refresh is in flight', 4000);
  assert.deepEqual(puts, [{ enabled: true }]);
  await desk.locator('[role=alertdialog]').waitFor({ state: 'hidden' });

  // A late pre-enable background GET must not overwrite the committed enabled=true state.
  releaseHeldGet();
  await desk.waitForTimeout(200);
  assert.equal(await desk.getByRole('switch', { name: '开启手机遥控' }).getAttribute('aria-checked'), 'true');
});
