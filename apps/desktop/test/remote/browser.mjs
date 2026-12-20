//! Boots isolated loopback binaries for browser interaction tests.
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { existsSync } from 'node:fs';
import { mkdtemp, rm, symlink } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { delimiter, join } from 'node:path';
import { setTimeout as pause } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

const repo = fileURLToPath(new URL('../../../../', import.meta.url));
const consoleDir = join(repo, 'apps/desktop/dist');
const binaries = process.env.CARGO_TARGET_DIR ?? join(repo, 'target');
export const server = join(binaries, 'debug/cursor-server');
export const relay = join(binaries, 'debug/queryone-remote-relay');
let playwright;
try {
  playwright = createRequire(import.meta.url)('playwright');
} catch (error) {
  if (error.code !== 'MODULE_NOT_FOUND') throw error;
}

export const unavailable = !playwright ? 'requires Playwright' :
  process.platform === 'win32' ? 'test uses a POSIX command fixture' :
  !existsSync(server) || !existsSync(join(consoleDir,'index.html')) ? 'build cursor-server and the desktop console' : false;

export async function listen(listener) {
  listener.listen(0,'127.0.0.1');
  await once(listener,'listening');
  return '127.0.0.1:' + listener.address().port;
}

export async function reserve() {
  const listener = createServer();
  const address = await listen(listener);
  await new Promise(resolve => listener.close(resolve));
  return address;
}

export async function until(test, reason, timeout = 15000) {
  const end = Date.now() + timeout;
  while (Date.now() < end) {
    try {
      const ok = await test();
      if (ok) return ok;
    } catch (error) {
      if (!error.cause?.code?.includes('CONN')) throw error;
    }
    await pause(100);
  }
  throw new Error('Timed out waiting for ' + reason);
}

export async function start(t) {
  const home = await mkdtemp(join(tmpdir(),'queryone-browser-'));
  // Expose only `node` without leaking sibling CLIs (e.g. ~/.local/bin/codex) from dirname(process.execPath).
  const nodeBin = await mkdtemp(join(tmpdir(),'queryone-node-'));
  await symlink(process.execPath, join(nodeBin, 'node'));
  const browser = await playwright[process.env.ENGINE ?? 'chromium'].launch();
  const running = new Set();
  const errors = [];
  t.after(async () => {
    await browser.close();
    await Promise.all(Array.from(running, child => stop(child)));
    await rm(home, { recursive:true, force:true });
    await rm(nodeBin, { recursive:true, force:true });
    if (errors.length) throw new AggregateError(errors,'Unexpected browser or process error');
  });
  function launch(binary, settings) {
    // Neither login state nor developer-installed CLIs reach an isolated browser test.
    const child = spawn(binary, [], {
      cwd:home, stdio:'ignore', detached:process.platform !== 'win32',
      env:{
        HOME:home, CODEX_HOME:join(home,'.codex'), CLAUDE_CONFIG_DIR:join(home,'.claude'),
        PATH:[home,nodeBin,'/usr/bin','/bin','/usr/sbin','/sbin'].join(delimiter),
        CURSOR_CLI_PATH_ONLY:'1',
        NO_PROXY:'127.0.0.1,localhost', TMPDIR:home, CURSOR_CONSOLE_DIR:consoleDir, ...settings,
      },
    });
    child.on('error', error => errors.push(error));
    child.once('exit', () => running.delete(child));
    running.add(child);
    return child;
  }
  async function stop(child) {
    if (!running.has(child)) return;
    const pid = child.pid;
    const exited = once(child,'exit');
    // Graceful SIGTERM lets cursor-server shut down and reap spawned agent process trees.
    try {
      child.kill('SIGTERM');
    } catch {}
    const finished = await Promise.race([
      exited.then(() => true),
      pause(4000).then(() => false),
    ]);
    if (!finished) {
      if (process.platform !== 'win32' && pid) {
        try { process.kill(-pid, 'SIGKILL'); } catch {}
      }
      try { child.kill('SIGKILL'); } catch {}
      await exited;
    }
    if (process.platform !== 'win32' && pid) {
      try { process.kill(-pid, 'SIGKILL'); } catch {}
    }
  }
  async function page(options) {
    const tab = await browser.newPage({ locale:'zh-CN', ...options });
    tab.on('pageerror', e => errors.push(e));
    tab.setDefaultTimeout(12000);
    return tab;
  }
  const control = await reserve();
  const base = 'http://' + control + '/__byok-api__/';
  const status = async () => {
    const response = await fetch(base + 'api/remote');
    if (!response.ok) throw new Error('Remote status HTTP ' + response.status);
    return response.json();
  };
  async function host() {
    const child = launch(server, { CURSOR_CONTROL_ADDR:control, CURSOR_LISTEN_ADDR:await reserve(),
      CURSOR_DATABASE_URL:'sqlite://' + join(home,'host.db') });
    await until(status, 'loopback desktop');
    return child;
  }
  return { base, home, host, launch, page, status, stop };
}
