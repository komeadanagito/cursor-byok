//! Provides a loopback identity provider and relay to a fresh browser profile.
import assert from 'node:assert/strict';
import { chmod, copyFile, mkdir } from 'node:fs/promises';
import { createServer } from 'node:http';
import { join } from 'node:path';
import { listen, relay, reserve, until } from './browser.mjs';

export async function network(t, { home, launch }) {
  const fixture = new URL('./codex.cjs',import.meta.url);
  await copyFile(fixture,join(home,'codex'));
  await chmod(join(home,'codex'),0o700);
  const project=join(home,'demo');
  await mkdir(project);
  const identity = createServer(async (req,res) => {
    const chunks=[];
    for await (const chunk of req) chunks.push(chunk);
    const body = JSON.parse(Buffer.concat(chunks));
    const email='test@example.invalid';
    let data;
    if (req.url==='/api/v1/auth/login' && body.email===email && body.password==='local-test') {
      data={requires_2fa:true,temp_token:'otp-test',user_email_masked:'t***@example.invalid'};
    } else if (req.url==='/api/v1/auth/login/2fa' && body.temp_token==='otp-test' && body.totp_code==='123456') {
      data={token_type:'Bearer',access_token:'only-for-this-test',user:{email,id:123}};
    } else {
      res.writeHead(401);
      res.end();
      return;
    }
    res.writeHead(200,{'Content-Type':'application/json'});
    res.end(JSON.stringify({code:0,data}));
  });
  t.after(()=>{identity.closeAllConnections();identity.close()});
  const issuer='http://'+await listen(identity);
  const address=await reserve();
  const origin='http://'+address;
  async function boot() {
    const child=launch(relay,{
      QUERYONE_RELAY_LISTEN:address, QUERYONE_RELAY_PUBLIC_URL:origin,
      QUERYONE_RELAY_AUTH_URL:issuer, QUERYONE_RELAY_DATA_DIR:join(home,'relay'),
    });
    await until(async()=> (await fetch(origin+'/health')).ok,'local relay');
    return child;
  }
  return { boot, origin, project };
}

export const button = (root,name) => root.getByRole('button',{name,exact:true});

export async function authenticate(tab) {
  await tab.locator('input[type=email]').fill('test@example.invalid');
  await tab.locator('input[type=password]').fill('local-test');
  await tab.locator('form button[type=submit]').click();
  await tab.locator('input[autocomplete=one-time-code]').fill('123456');
  await tab.locator('form button[type=submit]').click();
}

export async function pair(desk, phone, origin, status) {
  await button(desk,'免密码绑定').click();
  await desk.locator('details summary').filter({hasText:'中继服务器'}).click();
  await desk.locator('input[type=url]').fill(origin);
  await desk.locator('input[type=email]').fill('test@example.invalid');
  await button(desk,'申请绑定').click();
  const pending=desk.locator('[data-host-request-status=pending] [data-host-code]');
  const code=await pending.innerText();
  await desk.reload();
  assert.equal(await pending.innerText(),code);
  await phone.goto(origin);
  await authenticate(phone);
  assert.equal(await phone.locator('.host-request code').innerText(),code);
  await phone.locator('[data-action=approve]').click();
  await until(async()=> (await status()).web_tunnel.bound,'signed host binding',22000);
  await desk.getByRole('switch',{name:'开启手机遥控'}).click();
  await button(desk,'开启').click();
  const id=await until(async()=>{
    const {web_tunnel:tunnel}=await status();
    return tunnel.connected && tunnel.machine_id;
  },'connected host');
  await phone.goto(origin);
  await phone.locator('a[href$="/m/'+id+'/"]').click();
  await button(phone,'申请连接').click();
  const challenge=await phone.locator('.device-approval strong').innerText();
  await phone.reload();
  assert.equal(await phone.locator('.device-approval strong').innerText(),challenge);
  await desk.getByText(challenge,{exact:true}).waitFor();
  await desk.getByRole('button',{name:/批准 /}).click();
  await phone.locator('.workspace-hero button:enabled').first().waitFor();
}
