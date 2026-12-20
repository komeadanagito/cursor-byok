//! Exercises mobile controls with the actual remote styles and components in Chromium.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { createRequire } from "node:module";
import test from "node:test";

// NODE_PATH may point to an external Playwright installation for the browser suite.
const require = createRequire(import.meta.url);
let chromium;
try {
  ({ chromium } = require("playwright"));
} catch (error) {
  if (error.code !== "MODULE_NOT_FOUND") throw error;
}

const web = new URL("../../../crates/remote-client/web/", import.meta.url);
test("phone actions remain reachable above the keyboard", { skip: !chromium && "requires Playwright" }, async t => {
  const browser = await require("playwright")[process.env.REMOTE_BROWSER || "chromium"].launch();
  t.after(() => browser.close());
  const page = await browser.newPage({
    viewport: { width: 390, height: 350 }, deviceScaleFactor: 2, hasTouch: true,
    isMobile: true, reducedMotion: "reduce", locale: "zh-CN",
  });
  await page.route("**/*", async route => {
    const file = new URL(route.request().url()).pathname.slice(1);
    if (file === "index.html") {
      const html = await readFile(new URL(file, web), "utf8");
      return route.fulfill({ contentType: "text/html", body: html.replace(/<script .*app\.js.*<\/script>/, "") });
    }
    return route.fulfill({ path: new URL(file, web).pathname });
  });
  await page.goto("http://remote.test/index.html");
  await page.evaluate(async () => {
    document.body.classList.add("agent-workspace");
    document.body.dataset.view = "chat";
    document.querySelector("#dock").hidden = false;
  });
  const reachable = selector => page.locator(selector).evaluate(button => {
    const r = button.getBoundingClientRect();
    return document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2)?.closest("button") === button;
  });
  await t.test("a narrow draft shows the worktree action without a hidden third row", async () => {
    await page.setViewportSize({ width: 320, height: 568 });
    await page.evaluate(async () => {
      const { drawChips } = await import("./dock.js");
      drawChips(document.querySelector("#chips"), { open: true, draft: "demo", agent: "codex", mode: "agent" },
        { add() {}, onAgent() {}, worktree: { enabled: false } });
    });
    assert.ok(await reachable(".chip-worktree"));
  });
  await t.test("approval, stop and header do not cover one another", async () => {
    await page.setViewportSize({ width: 390, height: 350 });
    await page.evaluate(async () => {
      const { createQueued } = await import("./queued.js");
      const { drawAsked, drawChips } = await import("./dock.js");
      drawChips(document.querySelector("#chips"), { open: true, model: "demo", mode: "agent" }, { add() {} });
      const chat = { agent: "codex", asked: [{ id: "ask", kind: "command", subject: "git status" }],
        queued: [{ id: "1", text: "First" }, { id: "2", text: "Second" }] };
      createQueued(document.querySelector("#queued"), {}).draw("chat", chat);
      drawAsked(document.querySelector("#asked"), chat);
      const latest = document.querySelector("#latest");
      latest.hidden = false;
      latest.textContent = "Latest";
    });
    assert.ok(await reachable("#composer button[type=submit]"), "stop");
    assert.ok(await reachable("#asked .go"), "approve");
    const latest = await page.locator("#latest").boundingBox();
    const head = await page.locator(".chat-head").boundingBox();
    assert.ok(latest.y >= head.y + head.height);
    const chipsBox = await page.locator("#composer .chips").boundingBox();
    const fieldBox = await page.locator("#composer textarea").boundingBox();
    assert.ok(fieldBox.x - (chipsBox.x + chipsBox.width) >= 4, "chips should keep a clear gap before textarea");
  });
  await t.test("queue edits can be saved without scrolling past the editor", async () => {
    await page.evaluate(async () => {
      document.querySelector("#asked").hidden = document.querySelector("#latest").hidden = true;
      const { createQueued } = await import("./queued.js");
      createQueued(document.querySelector("#queued"), {}).draw("chat", { queued: [{ id: "1", text: "First" }] });
      document.querySelector(".queue-actions button:nth-last-child(2)").click();
    });
    assert.ok(await reachable(".queue-editor-actions button:last-child"));
  });
  await t.test("Git can show a file and a diff together", async () => {
    await page.evaluate(async () => {
      const { createGitPanel } = await import("./diff.js");
      const git = createGitPanel({
        run: async ({ type }) => ({
          type, status: { isRepo: true, branch: "main", files: [{ path: "README.md" }] }, diff: "+hello",
        }),
      });
      const dialog = document.querySelector("#sheet");
      dialog.dataset.wide = "true";
      dialog.innerHTML = '<header class="sheet-head"><button>Git</button></header>';
      dialog.append(git.root);
      dialog.showModal();
      await git.refresh();
    });
    const body = await page.locator(".git-body").boundingBox();
    assert.ok(body.height >= 88 && body.y + 88 <= 350);
  });
  await t.test("tapping the thumbnail center opens the image instead of deleting it", async () => {
    await page.setViewportSize({ width: 390, height: 844 });
    await page.evaluate(() => {
      document.querySelector("#sheet").close();
      const tray = document.querySelector("#attachments");
      tray.hidden = false;
      tray.innerHTML = '<div class="image-thumb"><button><img></button><button></button></div>';
    });
    assert.ok(await reachable(".image-thumb button:first-child"));
  });
});

test("appearance changes reveal the chosen palette from its radio button and honor accessibility settings",
  { skip: !chromium && "requires Playwright" }, async t => {
    const browser = await require("playwright")[process.env.REMOTE_BROWSER || "chromium"].launch();
    t.after(() => browser.close());
    for (const mobile of [true, false]) {
      const page = await browser.newPage({
        viewport: mobile ? { width: 390, height: 844 } : { width: 1024, height: 768 },
        isMobile: mobile, hasTouch: mobile, colorScheme: "light",
      });
      page.setDefaultTimeout(3000);
      const errors = [];
      page.on("pageerror", error => errors.push(error.message));
      await page.routeWebSocket("**/*", () => {});
      await page.route("**/*", route => {
        const file = new URL(route.request().url()).pathname.split("/").pop();
        if (file === "pair") return route.fulfill({ json: { token: "fixture" } });
        if (!file.endsWith(".css") && !file.endsWith(".js") && file !== "index.html") return route.abort();
        return route.fulfill({ path: new URL(file, web).pathname });
      });
      await page.goto("http://localhost/" + (mobile ? "m/test/index.html#fixture" : "__byok-api__/api/remote/agent/index.html"));
      await page.locator(mobile ? '#tabs [data-tab="settings"]' : ".side-foot button").first().click();
      const options = page.getByRole("radio");
      const dark = options.nth(2);
      await dark.evaluate(button => button.addEventListener("click", () => {
        window.originRect = button.getBoundingClientRect();
      }, { once: true }));
      await dark.click();
      await page.waitForFunction(() => document.documentElement.dataset.theme === "dark");
      if (await page.evaluate(() => typeof document.startViewTransition === "function")) {
        await page.waitForFunction(() => document.getAnimations().some(a => a.animationName === "q-theme-ripple"));
        const origin = await page.evaluate(() => {
          const box = window.originRect;
          const style = document.documentElement.style;
          return Math.hypot(parseFloat(style.getPropertyValue("--theme-x")) - box.left - box.width / 2,
            parseFloat(style.getPropertyValue("--theme-y")) - box.top - box.height / 2);
        });
        assert.ok(origin < 2);
      }
      await options.evaluateAll(buttons => { buttons[1].click(); buttons[2].click(); buttons[0].click(); });
      await page.waitForFunction(() => !document.documentElement.dataset.theme &&
        !document.documentElement.classList.contains("theme-switching"));
      await page.emulateMedia({ colorScheme: "dark", reducedMotion: "reduce" });
      await page.waitForFunction(() => getComputedStyle(document.documentElement).colorScheme === "dark");
      await options.first().press("ArrowRight");
      assert.equal(await options.nth(1).getAttribute("aria-checked"), "true");
      assert.equal(await page.evaluate(() => document.documentElement.dataset.theme), "light");
      await page.evaluate(() => {
        document.startViewTransition = () => { throw new Error("snapshot unavailable"); };
      });
      await page.emulateMedia({ reducedMotion: "no-preference" });
      await dark.click();
      assert.equal(await page.evaluate(() => document.documentElement.dataset.theme), "dark");
      await page.evaluate(() => { document.startViewTransition = undefined; });
      await options.nth(1).click();
      assert.equal(await page.evaluate(() => document.documentElement.dataset.theme), "light");
      assert.deepEqual(errors, []);
      await page.close();
    }
  });

test('appearance of glass sheets keeps underlying text unreadable even without backdrop blur', {
  skip:!chromium && 'requires Playwright',
}, async t => {
  const browser=await require('playwright')[process.env.REMOTE_BROWSER || 'chromium'].launch();
  t.after(()=>browser.close());
  const page=await browser.newPage({viewport:{width:910,height:647},reducedMotion:'reduce'});
  await page.setContent('<!doctype html><body class="agent-workspace"><dialog id="sheet"><div class="model-picker"></div></dialog>');
  for (const file of ['style.css','picker.css']) await page.addStyleTag({path:new URL(file,web).pathname});
  await page.evaluate(()=>document.querySelector('#sheet').showModal());
  for(const scheme of ['light','dark']) {
    await page.emulateMedia({colorScheme:scheme});
    const values=await page.evaluate(()=>{
      const ctx=document.createElement('canvas').getContext('2d');
      const sheet=getComputedStyle(document.querySelector('dialog'));
      ctx.fillStyle=sheet.backgroundColor;
      ctx.fillRect(0,0,1,1);
      return Array.from(ctx.getImageData(0,0,1,1).data);
    });
    assert.ok(values[3]>=245,scheme+' '+values);
    assert.ok(scheme==='light' ? values[0]>235 : values[0]<35,scheme+' '+values);
  }
});

test('model picker sheet blocks bleed-through, keeps selected row distinct, and avoids layout jump across accessibility modes', {
  skip: !chromium && 'requires Playwright',
}, async t => {
  const engine = process.env.REMOTE_BROWSER || 'chromium';
  const browser = await require('playwright')[engine].launch();
  t.after(() => browser.close());
  const page = await browser.newPage({ viewport: { width: 1024, height: 700 }, locale: 'zh-CN' });
  const cdp = engine === 'chromium' ? await page.context().newCDPSession(page) : null;
  await page.route('**/*', async route => {
    const file = new URL(route.request().url()).pathname.slice(1);
    if (file === 'index.html') {
      const html = await readFile(new URL(file, web), 'utf8');
      return route.fulfill({ contentType: 'text/html', body: html.replace(/<script .*app\.js.*<\/script>/, '') });
    }
    if (/^[\w.-]+\.(css|js|png)$/.test(file)) return route.fulfill({ path: new URL(file, web).pathname });
    return route.abort();
  });
  await page.goto('http://remote.test/index.html');
  await page.evaluate(async () => {
    document.body.classList.add('agent-workspace');
    document.body.dataset.view = 'chat';
    document.body.dataset.sidebar = 'open';
    document.querySelector('#dock').hidden = false;
    document.querySelector('#transcript').innerHTML =
      '<div class="prose"><p>Underlying high-contrast text behind the sheet.</p></div>' +
      '<div class="step steps" data-kind="thinking" data-state="running"><div class="step-line"><span class="step-name">Thinking…</span></div></div>';
    document.querySelector('#toast').textContent = 'Toast over content';
    const find = document.createElement('div');
    find.className = 'thread-find';
    document.querySelector('#scroll').before(find);
    const drop = document.createElement('div');
    drop.className = 'image-drop';
    document.querySelector('#composer').append(drop);
    const { gitInspector } = await import('./inspector.js');
    gitInspector(document.querySelector('#git-btn'), document.querySelector('#sheet'), {
      openSheet() {}, width: 380, save() {},
    });
  });

  const rgba = selector => page.evaluate(sel => {
    const el = document.querySelector(sel);
    const ctx = document.createElement('canvas').getContext('2d');
    ctx.fillStyle = getComputedStyle(el).backgroundColor;
    ctx.fillRect(0, 0, 1, 1);
    return Array.from(ctx.getImageData(0, 0, 1, 1).data);
  }, selector);

  const rects = () => page.evaluate(() => ['#sidebar', '#scroll', '#composer'].map(sel => {
    const r = document.querySelector(sel).getBoundingClientRect();
    return [r.x, r.y, r.width, r.height];
  }));

  const openPicker = () => page.evaluate(async () => {
    const { drawTune, modelPicker } = await import('./tune.js');
    const tuning = document.createElement('div');
    tuning.className = 'tune';
    drawTune(tuning, {
      effort: { now: 'medium', label: 'Medium', items: [{ id: 'low', label: 'Low' }, { id: 'medium', label: 'Medium' }, { id: 'high', label: 'High' }] },
    }, () => {});
    const dialog = document.querySelector('#sheet');
    const content = modelPicker([
      { id: 'gpt-5.4', name: 'gpt-5.4', label: 'GPT-5.4' },
      { id: 'claude-sonnet-4-6', name: 'claude-sonnet-4-6', label: 'Claude Sonnet 4.6' },
    ], 'gpt-5.4', () => {}, tuning, () => dialog.close());
    dialog.replaceChildren(content);
    dialog.showModal();
  });

  for (const scheme of ['light', 'dark']) {
    await page.emulateMedia({ colorScheme: scheme, reducedMotion: 'no-preference' });
    const beforeOpen = await rects();
    await openPicker();
    const whileOpen = await rects();

    // --glass must remain globally translucent (not globally raised to opaque).
    const glassAlpha = await page.evaluate(() => {
      const ctx = document.createElement('canvas').getContext('2d');
      ctx.fillStyle = getComputedStyle(document.documentElement).getPropertyValue('--glass').trim();
      ctx.fillRect(0, 0, 1, 1);
      return ctx.getImageData(0, 0, 1, 1).data[3];
    });
    assert.ok(glassAlpha < 235, `${scheme} --glass should stay translucent, got ${glassAlpha}`);

    // Dialog, toast, thread-find, and image-drop keep underlying text unreadable even without blur.
    for (const sel of ['dialog', '#toast', '.thread-find', '.image-drop']) {
      const c = await rgba(sel);
      assert.ok(c[3] >= 250, `${scheme} ${sel} alpha ${c}`);
      assert.ok(scheme === 'light' ? c[0] > 235 : c[0] < 35, `${scheme} ${sel} channel ${c}`);
      if (scheme === 'dark') assert.ok(c[2] - c[0] <= 4, `${scheme} ${sel} should be pure carbon without blue tint: ${c}`);
    }

    // Dialog keeps specular highlight and backdrop blur at rest.
    const glassEffects = await page.evaluate(() => {
      const s = getComputedStyle(document.querySelector('dialog'));
      return { blur: s.backdropFilter || s.webkitBackdropFilter, shadow: s.boxShadow };
    });
    assert.match(glassEffects.blur, /blur\(/, `${scheme} dialog keeps backdrop blur`);
    assert.match(glassEffects.shadow, /inset/, `${scheme} dialog keeps specular top-edge highlight`);

    // Selected model row and active effort row stand out clearly from the sheet background.
    const sheetBg = await rgba('dialog');
    for (const sel of ['.model-picker .model-list button[aria-selected="true"]', '.model-picker .tune [aria-checked="true"]']) {
      const rowBg = await rgba(sel);
      const delta = Math.abs(rowBg[0] - sheetBg[0]) + Math.abs(rowBg[1] - sheetBg[1]) + Math.abs(rowBg[2] - sheetBg[2]);
      assert.ok(delta >= 24, `${scheme} ${sel} should be visibly distinct from dialog (${rowBg} vs ${sheetBg})`);
      if (scheme === 'dark') assert.ok(rowBg[2] - rowBg[0] <= 4, `${scheme} ${sel} should stay neutral carbon (${rowBg})`);
    }

    // Tuning header aligns cleanly with the model list instead of inheriting a 14px top margin from #sheet h3.
    const tuneMarginTop = await page.evaluate(() => parseFloat(getComputedStyle(document.querySelector('#sheet .model-picker .tune h3')).marginTop));
    assert.ok(tuneMarginTop <= 6, `${scheme} tune h3 top margin should be <= 6px, got ${tuneMarginTop}`);

    // Disabling backdrop-filter still keeps the dialog opaque enough to prevent bleed-through.
    await page.addStyleTag({ content: 'dialog.no-blur-test { backdrop-filter: none !important; -webkit-backdrop-filter: none !important; }' });
    await page.evaluate(() => document.querySelector('dialog').classList.add('no-blur-test'));
    const noBlurBg = await rgba('dialog');
    assert.ok(noBlurBg[3] >= 245, `${scheme} dialog without blur alpha ${noBlurBg}`);
    await page.evaluate(() => document.querySelector('dialog').classList.remove('no-blur-test'));

    // prefers-reduced-transparency makes floating sheets and chrome completely opaque without blur.
    if (cdp) {
      await cdp.send('Emulation.setEmulatedMedia', {
        features: [
          { name: 'prefers-color-scheme', value: scheme },
          { name: 'prefers-reduced-transparency', value: 'reduce' },
        ],
      });
      assert.equal(await page.evaluate(() => matchMedia('(prefers-reduced-transparency: reduce)').matches), true);
      for (const sel of ['dialog', '#toast', '.chat-head', '.thread-find', '.image-drop']) {
        const c = await rgba(sel);
        assert.equal(c[3], 255, `${scheme} reduced-transparency ${sel} must be fully opaque, got ${c}`);
        const blur = await page.evaluate(s => {
          const style = getComputedStyle(document.querySelector(s));
          return style.backdropFilter || style.webkitBackdropFilter || 'none';
        }, sel);
        assert.equal(blur, 'none', `${scheme} reduced-transparency ${sel} must disable backdrop blur`);
      }
      await cdp.send('Emulation.setEmulatedMedia', {
        features: [
          { name: 'prefers-color-scheme', value: scheme },
          { name: 'prefers-reduced-transparency', value: 'no-preference' },
        ],
      });
    } else {
      // WebKit Playwright does not expose reduced-transparency media emulation; confirm the CSS fallback rules are loaded.
      const hasFallback = await page.evaluate(() => {
        const texts = Array.from(document.styleSheets).flatMap(sheet => Array.from(sheet.cssRules, rule => rule.cssText));
        return {
          reducedTransparency: texts.some(text => text.includes('prefers-reduced-transparency: reduce') && text.includes('dialog')),
          noBackdropSupport: texts.some(text => text.includes('@supports not') && text.includes('backdrop-filter') && text.includes('dialog')),
        };
      });
      assert.equal(hasFallback.reducedTransparency, true);
      assert.equal(hasFallback.noBackdropSupport, true);
    }

    // prefers-reduced-motion disables dialog transition and keeps running thinking label opaque/readable.
    await page.emulateMedia({ colorScheme: scheme, reducedMotion: 'reduce' });
    const motion = await page.evaluate(() => {
      const dialogStyle = getComputedStyle(document.querySelector('dialog'));
      const thinkingColor = getComputedStyle(document.querySelector('.step[data-kind="thinking"] .step-name')).color;
      const ctx = document.createElement('canvas').getContext('2d');
      ctx.fillStyle = thinkingColor;
      ctx.fillRect(0, 0, 1, 1);
      return { duration: dialogStyle.transitionDuration, thinkingAlpha: ctx.getImageData(0, 0, 1, 1).data[3] };
    });
    assert.equal(motion.duration, '0s', `${scheme} reduced-motion dialog transition must be 0s`);
    assert.ok(motion.thinkingAlpha >= 200, `${scheme} reduced-motion thinking label must not stay transparent`);

    // Closing the picker leaves zero layout jump on sidebar, transcript scroll area, and composer.
    await page.evaluate(() => document.querySelector('#sheet').close());
    const afterClose = await rects();
    for (let i = 0; i < beforeOpen.length; i++) {
      for (let j = 0; j < 4; j++) {
        assert.ok(Math.abs(beforeOpen[i][j] - whileOpen[i][j]) <= 0.5, `${scheme} open layout jump`);
        assert.ok(Math.abs(beforeOpen[i][j] - afterClose[i][j]) <= 0.5, `${scheme} close layout jump`);
      }
    }

    // Standard sticky sheet header must also keep an opaque/nearly-opaque surface so scrolled rows never bleed behind it.
    await page.evaluate(() => {
      const dialog = document.querySelector('#sheet');
      dialog.innerHTML = '<div class="sheet-head"><h2>Agents</h2></div><div class="sheet-items"><button type="button">Grok Build</button></div>';
      dialog.showModal();
    });
    const headBg = await rgba('.sheet-head');
    assert.ok(headBg[3] >= 245, `${scheme} sticky .sheet-head should not be transparent: ${headBg}`);
    await page.evaluate(() => document.querySelector('#sheet').close());
  }

  // Responsive viewport matrix: no horizontal overflow at 320, 390, 768, 1024, 1440.
  for (const [width, height] of [[320, 568], [390, 844], [768, 900], [1024, 768], [1440, 900]]) {
    await page.setViewportSize({ width, height });
    await openPicker();
    const fit = await page.evaluate(() => {
      const dialog = document.querySelector('#sheet').getBoundingClientRect();
      return {
        docOverflow: document.documentElement.scrollWidth - document.documentElement.clientWidth,
        bodyOverflow: document.body.scrollWidth - document.body.clientWidth,
        dialogFitsX: dialog.left >= -0.5 && dialog.right <= window.innerWidth + 0.5,
        dialogFitsY: dialog.top >= -0.5 && dialog.bottom <= window.innerHeight + 0.5,
      };
    });
    assert.equal(fit.docOverflow, 0, `${width}x${height} document horizontal overflow`);
    assert.equal(fit.bodyOverflow, 0, `${width}x${height} body horizontal overflow`);
    assert.ok(fit.dialogFitsX && fit.dialogFitsY, `${width}x${height} picker dialog stays within viewport`);
    await page.evaluate(() => document.querySelector('#sheet').close());
  }
});

test('desktop T3 shell enforces compact sizing, flush panes, anchored popovers, icon actions, and live streaming UX', {
  skip: !chromium && 'requires Playwright',
}, async t => {
  const engine = process.env.REMOTE_BROWSER || 'chromium';
  const browser = await require('playwright')[engine].launch();
  t.after(() => browser.close());
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 }, locale: 'en-US', colorScheme: 'light' });
  page.setDefaultTimeout(4000);
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));

  await page.route('**/*', route => {
    const file = new URL(route.request().url()).pathname.split('/').pop();
    if (!file || (!/^[\w.-]+\.(css|js|html)$/.test(file))) return route.abort();
    return route.fulfill({ path: new URL(file, web).pathname });
  });

  let wsSocket;
  const sentCommands = [];
  await page.routeWebSocket('**/ws', socket => {
    wsSocket = socket;
    const send = data => socket.send(JSON.stringify(data));
    send({
      type: 'overview', cursor: true, reachable: true,
      agents: [{ id: 'codex', available: true }, { id: 'claude_code', available: true }],
      workspaces: [
        {
          id: '/work/alpha', title: 'alpha', cursor: true,
          chats: [
            { id: 't1', label: 'Fix streaming', state: 'idle', agent: 'codex', updatedAt: Date.now() - 60_000 },
            { id: 't2', label: 'Add tests', state: 'idle', agent: 'claude_code', updatedAt: Date.now() - 120_000 },
          ],
        },
      ],
    });
    socket.onMessage(raw => {
      const msg = JSON.parse(raw);
      if (msg.attach) {
        send({
          type: 'chat', session: msg.attach, draft: null, agent: 'codex', open: true, running: false,
          mode: 'agent', model: 'GPT-5.4', modelId: 'gpt-5.4', modelName: 'gpt-5.4', asked: [], from: 0,
          tuning: { effort: { now: 'medium', label: 'Medium', items: [{ id: 'low', label: 'Low' }, { id: 'medium', label: 'Medium' }, { id: 'high', label: 'High' }] } },
          rows: [
            { key: 'u1', kind: 'human', text: 'Run tests' },
            { key: 'a1', kind: 'assistant', text: 'All green', blocks: [{ kind: 'text', runs: [{ text: 'All green' }] }] },
          ],
        });
      } else if (msg.draft) {
        send({
          type: 'chat', session: null, draft: msg.draft.workspace ?? msg.draft, agent: msg.draft.agent ?? 'codex',
          open: true, running: false, mode: 'agent', model: 'GPT-5.4', modelId: 'gpt-5.4', modelName: 'gpt-5.4',
          asked: [], from: 0, rows: [],
          tuning: { effort: { now: 'medium', label: 'Medium', items: [{ id: 'low', label: 'Low' }, { id: 'high', label: 'High' }] } },
        });
      } else if (msg.command) {
        sentCommands.push(msg.command);
        if (msg.command.type === 'menu' && msg.command.kind === 'model') {
          send({ type: 'menu', items: [
            { id: 'gpt-5.4', name: 'gpt-5.4', label: 'GPT-5.4' },
            { id: 'gpt-4.1', name: 'gpt-4.1', label: 'GPT-4.1' },
            { id: 'claude-sonnet-4-6', name: 'claude-sonnet-4-6', label: 'Claude Sonnet 4.6' },
          ] });
        } else if (msg.command.type === 'pick' && msg.command.kind === 'model') {
          send({ type: 'done' });
          const nextTuning = msg.command.id === 'gpt-4.1'
            ? null
            : { effort: { now: 'high', label: 'High', items: [{ id: 'low', label: 'Low' }, { id: 'high', label: 'High' }] } };
          setTimeout(() => send({
            type: 'chat', session: 't1', draft: null, agent: 'codex', open: true, running: false,
            mode: 'agent', model: msg.command.id === 'claude-sonnet-4-6' ? 'Claude Sonnet 4.6' : msg.command.id === 'gpt-4.1' ? 'GPT-4.1' : 'GPT-5.4',
            modelId: msg.command.id, modelName: msg.command.id, asked: [], from: 0,
            tuning: nextTuning,
            rows: [
              { key: 'u1', kind: 'human', text: 'Run tests' },
              { key: 'a1', kind: 'assistant', text: 'All green', blocks: [{ kind: 'text', runs: [{ text: 'All green' }] }] },
            ],
          }), 25);
        } else if (msg.command.type === 'checkpoint_list') {
          send({ type: 'checkpoints', items: [] });
        } else {
          send({ type: 'done' });
        }
      }
    });
  });

  await page.goto('http://127.0.0.1:31099/__byok-api__/api/remote/agent/index.html?lang=en-US');
  await page.locator('.thread-main').filter({ hasText: 'Fix streaming' }).click();
  await page.locator('#transcript .prose').waitFor();

  // 1. Desktop flush panes, uniform 52px topbar, compact T3 button/icon scale, no glass pill on .chat-actions
  const metrics = await page.evaluate(() => {
    const style = sel => getComputedStyle(document.querySelector(sel));
    const rect = sel => document.querySelector(sel)?.getBoundingClientRect();
    return {
      bodyPadLeft: parseFloat(style('body').paddingLeft),
      sidebarRadius: parseFloat(style('#sidebar').borderTopLeftRadius),
      chatRadius: parseFloat(style('#chat').borderTopLeftRadius),
      sidebarBorderRight: parseFloat(style('#sidebar').borderRightWidth),
      brandHeight: Math.round(rect('.workspace-brand').height),
      chatHeadHeight: Math.round(rect('.chat-head').height),
      chatHeadBorderBottom: parseFloat(style('.chat-head').borderBottomWidth),
      chatHeadBlur: style('.chat-head').backdropFilter || style('.chat-head').webkitBackdropFilter || 'none',
      chatActionsRadius: parseFloat(style('.chat-actions').borderTopLeftRadius),
      chatActionsBorder: parseFloat(style('.chat-actions').borderTopWidth),
      toggleBtn: Math.round(rect('#toggle-side').width),
      toggleIcon: Math.round(rect('#toggle-side .icon').width),
      gitBtn: Math.round(rect('#git-btn').width),
      gitIconClass: document.querySelector('#git-btn .icon')?.getAttribute('class') ?? '',
      handoffVisible: !document.querySelector('#handoff-btn').hidden && getComputedStyle(document.querySelector('#handoff-btn')).display !== 'none',
      lineDisplay: getComputedStyle(document.querySelector('#line')).display,
      composerRadius: parseFloat(style('#composer').borderTopLeftRadius),
      composerBlur: style('#composer').backdropFilter || style('#composer').webkitBackdropFilter || 'none',
      chipModelHeight: Math.round(rect('.chip-model').height),
      chipAddWidth: Math.round(rect('.chip-add').width),
      chipAddIconClass: document.querySelector('.chip-add .icon')?.getAttribute('class') ?? '',
      submitSize: Math.round(rect('#composer button[type="submit"]').width),
      sideFootBtn: Math.round(rect('.side-foot button').width),
      folderAddOpacity: parseFloat(style('.folder-add').opacity),
      folderAddWidth: Math.round(rect('.folder-add').width),
      searchHeight: Math.round(rect('.project-search').height),
      historyVisible: !document.querySelector('.history-controls').hidden,
      historyIconClass: document.querySelector('.history-controls .icon')?.getAttribute('class') ?? '',
    };
  });

  assert.equal(metrics.bodyPadLeft, 0, 'desktop body must be flush with 0 padding');
  assert.equal(metrics.sidebarRadius, 0, 'desktop #sidebar must be flush without card radius');
  assert.equal(metrics.chatRadius, 0, 'desktop #chat must be flush without card radius');
  assert.equal(metrics.sidebarBorderRight, 1, 'desktop #sidebar must have 1px hairline border-right');
  assert.equal(metrics.brandHeight, 52, 'workspace-brand must be 52px');
  assert.equal(metrics.chatHeadHeight, 52, 'chat-head must be 52px');
  assert.equal(metrics.chatHeadBorderBottom, 0, 'chat-head must have no bottom border');
  assert.equal(metrics.chatHeadBlur, 'none', 'desktop chat-head must not blur');
  assert.equal(metrics.chatActionsRadius, 0, '.chat-actions must not be a rounded glass pill');
  assert.equal(metrics.chatActionsBorder, 0, '.chat-actions must not have a capsule border');
  assert.ok(metrics.toggleBtn <= 32, `toggle-side width ${metrics.toggleBtn} <= 32`);
  assert.ok(metrics.toggleIcon <= 16, `toggle-side icon ${metrics.toggleIcon} <= 16`);
  assert.ok(metrics.gitBtn <= 32, `git-btn width ${metrics.gitBtn} <= 32`);
  assert.match(metrics.gitIconClass, /icon-panelRight/, 'git-btn must use PanelRight icon');
  assert.equal(metrics.handoffVisible, false, 'handoff button must be removed from desktop top-right header');
  assert.equal(metrics.lineDisplay, 'none', '#line must be hidden when connection is ok');
  assert.equal(metrics.composerRadius, 16, 'desktop composer must have 16px radius');
  assert.equal(metrics.composerBlur, 'none', 'desktop composer must not blur');
  assert.ok(metrics.chipModelHeight <= 30, `chip-model height ${metrics.chipModelHeight} <= 30`);
  assert.ok(metrics.chipAddWidth <= 30, `chip-add width ${metrics.chipAddWidth} <= 30`);
  assert.match(metrics.chipAddIconClass, /icon-paperclip/, 'chip-add must use Paperclip icon');
  assert.equal(metrics.submitSize, 32, 'desktop submit button must be 32x32');
  assert.equal(metrics.sideFootBtn, 32, 'desktop settings button must be 32x32');
  assert.equal(metrics.folderAddOpacity, 0, 'desktop folder-add must be hover-only');
  assert.equal(metrics.folderAddWidth, 24, 'desktop folder-add must be 24x24');
  assert.equal(metrics.searchHeight, 32, 'desktop search input container must be 32px tall');
  assert.equal(metrics.historyVisible, true, 'history arrows must stay rendered in place even when disabled');
  assert.match(metrics.historyIconClass, /icon-arrowLeft/, 'history back must use ArrowLeft icon');

  // 2. #toggle-side stays anchored at identical X when sidebar collapses & reopens
  const toggleOpenX = (await page.locator('#toggle-side').boundingBox()).x;
  await page.locator('#toggle-side').click();
  const toggleCollapsedX = (await page.locator('#toggle-side').boundingBox()).x;
  assert.ok(Math.abs(toggleOpenX - toggleCollapsedX) < 1, `#toggle-side teleported: ${toggleOpenX} -> ${toggleCollapsedX}`);
  await page.locator('#toggle-side').click();

  // 3. Clicking search magnifier focuses input instead of opening Command Palette
  await page.locator('.project-search .search-focus').click();
  assert.equal(await page.evaluate(() => document.activeElement === document.querySelector('.project-search input')), true);
  assert.equal(await page.evaluate(() => document.querySelector('#sheet').open), false);

  // 4. Anchored Attach popover (.chip-add) has ONLY attach/file actions
  await page.locator('.chip-add').click();
  const attachInfo = await page.evaluate(() => {
    const dialog = document.querySelector('#sheet');
    const chip = document.querySelector('.chip-add').getBoundingClientRect();
    const box = dialog.getBoundingClientRect();
    return {
      anchored: dialog.dataset.anchored,
      aboveChip: box.bottom <= chip.top + 2,
      labels: Array.from(dialog.querySelectorAll('button')).map(b => b.textContent.trim()),
    };
  });
  assert.equal(attachInfo.anchored, 'true');
  assert.equal(attachInfo.aboveChip, true);
  assert.ok(attachInfo.labels.includes('Add images') && attachInfo.labels.includes('Find project files'));
  assert.ok(!attachInfo.labels.some(l => l.includes('Find in thread') || l.includes('@') || l.includes('/')));
  await page.keyboard.press('Escape');

  // 5. Anchored Thread Action Menu (#chats) contains Find in thread & Handoff without auto-ringing item #1
  await page.locator('#chats').click();
  const threadMenu = await page.evaluate(() => {
    const dialog = document.querySelector('#sheet');
    const trigger = document.querySelector('#chats').getBoundingClientRect();
    const box = dialog.getBoundingClientRect();
    return {
      anchored: dialog.dataset.anchored,
      belowTrigger: box.top >= trigger.bottom - 2,
      focusedContainer: document.activeElement === dialog,
      labels: Array.from(dialog.querySelectorAll('button')).map(b => b.textContent.trim()),
    };
  });
  assert.equal(threadMenu.anchored, 'true');
  assert.equal(threadMenu.belowTrigger, true);
  assert.equal(threadMenu.focusedContainer, true, 'anchored menu must focus dialog container so WebKit does not paint a focus ring on item #1');
  assert.ok(threadMenu.labels.includes('Find in thread'));
  assert.ok(threadMenu.labels.some(l => l.includes('Handoff')));
  await page.keyboard.press('Escape');

  // 6. Anchored Model Picker stays open when selecting model with tuning & has opaque surface
  await page.locator('.chip-model').click();
  await page.locator('.model-picker').waitFor();
  const pickerPos = await page.evaluate(() => {
    const dialog = document.querySelector('#sheet');
    const chip = document.querySelector('.chip-model').getBoundingClientRect();
    const box = dialog.getBoundingClientRect();
    return { anchored: dialog.dataset.anchored, width: Math.round(box.width), height: Math.round(box.height), aboveChip: box.bottom <= chip.top + 2 };
  });
  assert.equal(pickerPos.anchored, 'true');
  assert.equal(pickerPos.aboveChip, true);
  assert.ok(pickerPos.width <= 560, `picker width ${pickerPos.width} <= 560`);
  await page.getByRole('option', { name: 'GPT-4.1' }).click();
  await page.waitForFunction(() => document.querySelector('.chip-model')?.textContent.includes('GPT-4.1') && document.querySelectorAll('#sheet [role="radio"]').length === 0);
  await page.getByRole('option', { name: 'Claude Sonnet 4.6' }).click();
  await page.waitForFunction(() => document.querySelector('.chip-model')?.textContent.includes('Claude Sonnet 4.6'));
  assert.equal(await page.evaluate(() => document.querySelector('#sheet').open), true, 'model picker must stay open when switching from no-effort to effort model');
  assert.equal(await page.locator('#sheet [role="radio"]').count(), 2, 'effort radios must populate inside open picker');
  await page.keyboard.press('Escape');

  // 7. Live streaming: running command output auto-expands, ticking timer renders without checkpoints, prose has data-streaming, Stop is red
  wsSocket.send(JSON.stringify({
    type: 'chat', session: 't1', draft: null, agent: 'codex', open: true, running: true,
    mode: 'agent', model: 'Claude Sonnet 4.6', modelId: 'claude-sonnet-4-6', modelName: 'claude-sonnet-4-6',
    asked: [], from: 0,
    rows: [
      { key: 'u1', kind: 'human', text: 'Run tests' },
      { key: 't-run', kind: 'tool', status: 'loading', tool: { kind: 'run', title: 'Run', command: 'npm test', output: 'Running suite...\n1 passed' } },
      { key: 'a-live', kind: 'assistant', text: 'Working on it...', blocks: [{ kind: 'text', runs: [{ text: 'Working on it...' }] }] },
    ],
  }));
  await page.locator('#transcript [data-streaming="true"]').waitFor();
  await page.waitForFunction(() => {
    const stop = document.querySelector('#composer button[type="submit"][data-action="stop"]');
    if (!stop) return false;
    const ctx = document.createElement('canvas').getContext('2d');
    ctx.fillStyle = getComputedStyle(stop).backgroundColor;
    ctx.fillRect(0, 0, 1, 1);
    const [r, g, b] = ctx.getImageData(0, 0, 1, 1).data;
    return r >= 180 && g <= 90 && b <= 90;
  });
  const live = await page.evaluate(() => {
    const stop = document.querySelector('#composer button[type="submit"]');
    const ctx = document.createElement('canvas').getContext('2d');
    ctx.fillStyle = getComputedStyle(stop).backgroundColor;
    ctx.fillRect(0, 0, 1, 1);
    const stopRgb = Array.from(ctx.getImageData(0, 0, 1, 1).data);
    return {
      cmdOpen: Boolean(document.querySelector('#transcript .step[data-kind="run"] details')?.open),
      cmdOutput: document.querySelector('#transcript .step[data-kind="run"] pre.output')?.textContent ?? '',
      hasLiveTimer: Boolean(document.querySelector('#transcript .turn-time')?.textContent?.trim()),
      stopAction: stop.dataset.action,
      stopRgb,
    };
  });
  assert.equal(live.cmdOpen, true, 'running command with output must auto-expand');
  assert.match(live.cmdOutput, /Running suite/);
  assert.equal(live.hasLiveTimer, true, 'running turn without checkpoints must show a live ticking timer');
  assert.equal(live.stopAction, 'stop');
  assert.ok(live.stopRgb[0] >= 180 && live.stopRgb[1] <= 90 && live.stopRgb[2] <= 90, `stop button should be red, got ${live.stopRgb}`);
  assert.deepEqual(errors, []);
});
