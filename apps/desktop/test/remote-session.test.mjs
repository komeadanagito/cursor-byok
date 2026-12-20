//! Exercises the built console with a real Rust server and no user account or external model.
import assert from 'node:assert/strict';
import { existsSync } from 'node:fs';
import { readFile, rm, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import test from 'node:test';
import { start, unavailable, until } from './remote/browser.mjs';

test('opening desktop Agent with phone access disabled does not start a tunnel or pair any device', {
  skip:unavailable, timeout:40000,
}, async t => {
  const { base, home, host, page, status } = await start(t);
  await host();
  const desktop = await page({viewport:{width:1100,height:790}});
  await desktop.goto(base+'#/remote');
  const toggle = desktop.getByRole('switch',{name:'开启手机遥控'});
  await toggle.waitFor();
  for (const tool of ['Grok Build','Claude Code','Codex','Antigravity']) {
    await desktop.getByText(tool,{exact:true}).filter({visible:true}).first().waitFor();
  }
  assert.equal(await toggle.getAttribute('aria-checked'),'false');
  const enter = desktop.getByRole('button',{name:'进入 Agent',exact:true});
  assert.equal(await enter.isEnabled(),true);
  await enter.click();
  const workspace = desktop.frameLocator('iframe');
  await workspace.locator('.workspace-hero button:enabled').first().waitFor();
  const current = await status();
  assert.equal(current.enabled,false);
  assert.equal(current.web_tunnel.connected,false);
  assert.equal(current.devices.length,0);
  // Isolated browser tests must never discover or spawn real system CLIs from Homebrew.
  assert.equal(current.agents.every(agent => !agent.available), true, JSON.stringify(current.agents));
  assert.equal(existsSync(join(home, '.gemini')), false, 'host must not leak real agy files into temp HOME');
  await desktop.getByRole('link',{name:'返回'}).click();
  await toggle.waitFor();
  assert.equal(await toggle.getAttribute('aria-checked'),'false');
});

test('stopping a host terminates spawned agent grandchildren before removing temp HOME', {
  skip: unavailable, timeout: 40000,
}, async t => {
  const { base, home, host, page, stop } = await start(t);
  const pidFile = join(home, 'grandchild.pid');
  const marker = join(home, '.gemini', 'antigravity-cli', 'sub', 'tick');
  await writeFile(join(home, 'agy'), `#!/bin/sh
/bin/sh -c '
  echo $$ > "${pidFile}"
  while true; do
    mkdir -p "${join(home, '.gemini', 'antigravity-cli', 'sub')}"
    printf "x" > "${marker}"
    sleep 0.02
  done
' >/dev/null 2>&1 &
while IFS= read -r line; do
  case "$line" in
    *initialize*) printf '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}\\n' ;;
    *session/list*) printf '{"jsonrpc":"2.0","id":2,"result":{"sessions":[]}}\\n' ;;
  esac
done
`, { mode: 0o755 });
  const server = await host();
  const desktop = await page({ viewport: { width: 1100, height: 790 } });
  await desktop.goto(base + '#/remote');
  await desktop.getByRole('button', { name: '进入 Agent', exact: true }).click();
  await until(() => existsSync(pidFile) && existsSync(marker), 'agent grandchild writing into temp HOME', 10000);
  const grandchildPid = Number((await readFile(pidFile, 'utf8')).trim());
  assert.ok(Number.isInteger(grandchildPid) && grandchildPid > 1);
  // Ensure the grandchild is cleaned up even if the assertion fails before the fix.
  t.after(() => { try { process.kill(grandchildPid, 'SIGKILL'); } catch {} });

  await stop(server);

  let alive = true;
  try {
    process.kill(grandchildPid, 0);
  } catch (error) {
    alive = error.code !== 'ESRCH';
  }
  assert.equal(alive, false, `grandchild PID ${grandchildPid} survived host stop`);
  await rm(join(home, '.gemini'), { recursive: true, force: true });
});
