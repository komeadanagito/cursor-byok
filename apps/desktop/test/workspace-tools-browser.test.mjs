//! Exercises a desktop Agent tool session without touching a real project.
import test from 'node:test';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';

let playwright;
try { playwright = createRequire(import.meta.url)('playwright'); }
catch (error) { if (error.code !== 'MODULE_NOT_FOUND') throw error; }

test('file tabs keep the code and draft intact across tool changes', {
  skip: !playwright && 'requires Playwright',
}, async t => {
  const browser = await playwright.chromium.launch({headless:true,executablePath:process.env.CHROME_BIN});
  t.after(() => browser.close());
  const page = await browser.newPage({viewport:{width:1080,height:690},locale:'en-US'});
  page.setDefaultTimeout(2500);
  await page.route("**/*", route => {
    const file = new URL(route.request().url()).pathname.split("/agent/")[1];
    return file ? route.fulfill({path:fileURLToPath(new URL('../../../crates/remote-client/app/'+file, import.meta.url))}) : route.fulfill({json:{}});
  });
  let publish;
  await page.routeWebSocket("**/*", socket => {
    const overview = {type:"overview",cursor:true,reachable:true,workspaces:[{id:"/repo",title:"repo",chats:[{id:"one",label:"main",state:"idle"}]}]};
    const send = o => socket.send(JSON.stringify(o));
    publish ??= send;
    socket.onMessage(data => {
      const p = JSON.parse(data);
      if(p.attach || p.draft) send({type:"chat",session:p.attach,draft:p.draft,open:true,from:0,rows:[]});
      if(p.command?.type==="git_status") send({type:"git_status",status:{isRepo:true,files:[{path:"src/example.ts",status:"M",additions:17,deletions:4}]}});
      else if(p.command?.type==="git_diff") send({type:"git_diff",diff:"diff --git a/src/example.ts b/src/example.ts\n@@ -9 +9 @@\n-old\n+new\n"});
      else if(p.command?.type==="project_files") send({type:"project_files",entries:p.command.directory==="src"?[{path:"src/example.ts",kind:"file"},...Array.from({length:70},(_,i)=>({path:"src/z"+i,kind:"file"}))]:[{path:"src",kind:"directory"}]});
      else if(p.command?.type==="project_preview") send({type:"project_preview",path:p.command.path,contentType:"text/plain",bodyBase64:Buffer.from("const value = 42;").toString("base64")});
      else if(p.command) send({type:"done"});
    });
    setTimeout(()=>send(overview),80);
  });
  await page.goto("http://127.0.0.1:8040/__byok-api__/api/remote/agent/index.html?lang=en");
  const tool = name => page.getByRole('button',{name,exact:true});
  await page.locator("textarea").first().fill("main draft");
  publish({type:"chat",session:"one",open:true,from:0,rows:[{kind:"assistant",key:"review",blocks:[
    {runs:[{text:"First sentence"}]},{kind:"item",runs:[{text:"Next line"}]},{kind:"item",runs:[{text:"Last line"}]}
  ]}]});
  const first=page.getByText("First sentence",{exact:true});
  await first.waitFor();
  assert.equal(await page.getByText(/Click a sentence or select text/).count(),0);
  const start=await first.boundingBox();
  const finish=await page.getByText("Last line",{exact:true}).boundingBox();
  for (const reverse of [false,true]) {
    const a=[start.x+5,start.y+start.height/2];
    const b=[finish.x+43,finish.y+finish.height/2];
    await page.mouse.move(...(reverse?b:a));
    await page.mouse.down();
    await page.mouse.move(...(reverse?a:b),{steps:8});
    await page.waitForFunction(()=>CSS.highlights.get("review-target")?.size===3);
    assert.equal(await tool("Add comment").count(),0);
    await page.mouse.move(start.x-6,reverse?start.y-3:finish.y+finish.height+3);
    await page.mouse.up();
    await tool("Add comment").waitFor();
    assert.match(await page.evaluate(()=>getSelection().toString()),/Next line/);
    if(reverse) await tool("Clear selection").click();
    else await page.mouse.click(...a);
    assert.equal(await page.getByRole("dialog").count(),0);
    assert.equal(await page.evaluate(()=>CSS.highlights.has("review-target")),false);
    assert.equal(await page.evaluate(()=>getSelection().isCollapsed),true);
  }
  publish({type:"chat",session:"one",open:true,running:true,from:1,rows:[
    {kind:"tool",key:"step",text:"Run"},
    {kind:"assistant",key:"next",blocks:[{runs:[{text:"Another message here"}]}]}
  ]});
  const next=page.getByText("Another message here",{exact:true});
  await next.waitFor();
  const bottom=await next.boundingBox();
  const origin=[bottom.x+100,bottom.y+bottom.height/2];
  await page.mouse.move(start.x+5,start.y+12);
  await page.mouse.down();
  await page.mouse.move(bottom.x+100,bottom.y+8,{steps:10});
  assert.equal(await first.evaluate(el=>el.closest("[data-group-key]").contains(getSelection().getRangeAt(0).commonAncestorContainer)),true);
  await page.mouse.up();
  await tool("Clear selection").click();
  assert.equal(await page.locator(".live-tool-shine").last().evaluate(el=>getComputedStyle(el).userSelect),"none");
  const timer = await page.locator(".live-tool-shine").last().boundingBox();
  await page.mouse.move(timer.x+5,timer.y+6);
  await page.mouse.down();
  await page.mouse.move(...origin,{steps:6});
  await page.mouse.up();
  assert.equal(await page.evaluate(()=>getSelection().isCollapsed),true);
  const step = page.locator('[data-group-key] button[aria-expanded]').first();
  await step.click({timeout:2000});
  assert.equal(await step.getAttribute("aria-expanded"),"true");
  await step.click();
  for (const cancel of ["Escape","blur","collapse"]) {
    await page.mouse.move(...origin);
    await page.mouse.down();
    await page.mouse.move(start.x+12,start.y+10,{steps:10});
    if(cancel==="Escape") await page.keyboard.press("Escape");
    if(cancel==="blur"){ await page.evaluate(()=>{const sel=getSelection(),range=sel.getRangeAt(0).cloneRange();window.dispatchEvent(new Event("blur"));sel.removeAllRanges();sel.addRange(range);}); await page.mouse.move(start.x+35,start.y+10); }
    await page.mouse.up();
    if(cancel==="collapse"){
      await tool("Add comment").waitFor();
      assert.equal(await page.evaluate(()=>getSelection().toString().includes("First")),false);
      await page.evaluate(()=>getSelection().removeAllRanges());
    }
    await page.waitForFunction(()=>getSelection().isCollapsed && !CSS.highlights.has("review-target") && !document.querySelector(".review-selecting"));
    assert.equal(await page.getByRole("dialog").count(),0);
  }
  await first.evaluate(el=>{
    const last=el.closest("[data-group-key]").querySelectorAll(".min-w-0.flex-1")[1];
    window.getSelection().setBaseAndExtent(el.firstChild,6,document.createTreeWalker(last,NodeFilter.SHOW_TEXT).nextNode(),4);
    last.dispatchEvent(new MouseEvent("mouseup",{bubbles:true}));
  });
  await tool("Add comment").waitFor();
  assert.deepEqual(await page.evaluate(()=>[...CSS.highlights.get("review-target")].map(r=>r.toString())),["sentence","Next line","Last"]);
  assert.match(await page.evaluate(()=>window.getSelection().toString()),/sentence[\s\S]*Next line[\s\S]*Last/);
  const toolbar=await page.getByRole("dialog").boundingBox(),line=await first.boundingBox();
  assert.ok(toolbar.y+toolbar.height<=line.y,"selection tools clear the text above the first line");
  await page.keyboard.press("Escape");
  await page.evaluate(()=>window.getSelection().removeAllRanges());
  publish({type:"chat",session:"one",open:true,from:0,rows:[{kind:"human",key:"q1",text:"Check the blue button. 只评论这里。保留后面。"}]});
  const message=page.getByText("Check the blue button. 只评论这里。保留后面。",{exact:true});
  await message.waitFor();
  assert.equal(await tool("Comment on latest message").count(),0);
  for(const width of [1080,390]){
    await page.setViewportSize({width,height:740});
    await page.evaluate(()=>new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(()=>resolve()))));
    const point=await message.evaluate(el=>{
      const node=document.createTreeWalker(el,NodeFilter.SHOW_TEXT).nextNode();
      const index=node.data.indexOf("这里");
      const r=new Range();r.setStart(node,index);r.setEnd(node,index+1);
      const box=r.getBoundingClientRect();return [box.x+3,box.y+5];
    });
    await page.mouse.click(...point);
    await page.getByPlaceholder("Write a comment").waitFor();
    assert.equal(await page.locator("form blockquote").count(),0);
    assert.equal(await page.evaluate(()=>CSS.highlights.get("review-target").values().next().value.toString()),"只评论这里。");
    if(width===1080)await page.mouse.click(...point);
    else await page.keyboard.press("Escape");
    await page.getByPlaceholder("Write a comment").waitFor({state:"hidden"});
  }
  await page.setViewportSize({width:1080,height:690});
  await message.evaluate(el=>{
    const node=document.createTreeWalker(el,NodeFilter.SHOW_TEXT).nextNode();
    window.getSelection().setBaseAndExtent(node,10,node,14);
    el.dispatchEvent(new MouseEvent("mouseup",{bubbles:true}));
  });
  await tool("Add comment").click();
  await page.getByPlaceholder("Write a comment").fill("Try green");
  await tool("Post comment").click();
  await page.getByRole("blockquote",{name:"blue"}).waitFor();
  await tool("Reply").click();
  await page.getByPlaceholder("Write a reply").fill("Agreed");
  await tool("Post reply").click();
  await tool("Resolve").click();

  await page.getByText("Try green",{exact:true}).click();
  await page.waitForFunction(()=>CSS.highlights.get("comment-source")?.values().next().value?.toString()==="blue");
  await tool("Reopen").click();
  await page.getByText("Agreed",{exact:true}).waitFor();
  assert.equal(await page.locator("textarea").first().inputValue(),"main draft");
  await message.evaluate(el=>{
    const node=document.createTreeWalker(el,NodeFilter.SHOW_TEXT).nextNode();
    window.getSelection().setBaseAndExtent(node,15,node,21);
    el.dispatchEvent(new MouseEvent("mouseup",{bubbles:true}));
  });
  await tool("Highlight").click();
  await page.waitForFunction(()=>CSS.highlights.get("saved-review")?.values().next().value?.toString()==="button");
  assert.equal(await tool("Remove highlight").evaluate(el=>getComputedStyle(el).position),"absolute");
  await tool("Remove highlight").click();
  await page.waitForFunction(()=>!CSS.highlights.get("saved-review")?.size);
  assert.equal(await tool("Insert into chat").locator("svg").count(),1);
  await tool("Select all").click();
  await tool("Add to draft · 1").click();
  const chip=page.locator(".cm-content button");
  await chip.waitFor({timeout:2000});
  assert.equal(await chip.locator("svg").count(),1);
  assert.doesNotMatch(await page.locator(".cm-content").innerText(),/✎/);
  const feedback=(await page.locator(".cm-content .cm-line").allTextContents()).join("\n").replace(await chip.innerText(),await chip.getAttribute("title"));
  assert.match(feedback,/main draft[\s\S]*> blue\nTry green\nAgreed/);
  assert.doesNotMatch(feedback,/button/);
  publish({type:"chat",session:"one",open:true,from:1,rows:[{kind:"human",key:"q2",text:feedback},{kind:"assistant",key:"a2",text:"Green it is"}]});
  await tool("View answer").click();
  await chip.click();
  await page.locator("textarea").first().fill("main draft");
  await page.setViewportSize({width:390,height:780});
  await tool("Review notes").click();
  const mobileNotes=page.getByRole("region",{name:"Review notes"});
  await mobileNotes.getByText("Try green",{exact:true}).click();
  await mobileNotes.waitFor({state:"detached"});
  await tool("Delete comment").click();
  await tool("Cancel").click();
  await tool("Delete comment").click();
  await tool("Confirm deletion").click();
  await page.getByText("Agreed",{exact:true}).waitFor({state:"detached"});
  await page.setViewportSize({width:1350,height:760});
  await tool("Conversation branches").click();
  const menu=page.getByRole("dialog");
  assert.equal(await menu.locator("p").count(),0);
  assert.ok((await menu.boundingBox()).width<250);
  assert.equal(await page.locator("textarea").first().getAttribute("placeholder"),"Ask anything…");
  await menu.getByText("Create Git branch",{exact:true}).click();
  await menu.getByPlaceholder("Branch name").fill("topic/a");
  await menu.getByRole("button",{name:"Create",exact:true}).click();
  await page.getByText("Created Git branch topic/a").waitFor();
  assert.equal(await page.locator("textarea").first().inputValue(),"main draft");
  await tool("Changes").getByText("+17",{exact:true}).waitFor();
  await tool("Changes").getByText("−4",{exact:true}).waitFor();
  await tool("Changes").click();
  await page.getByText("8 unchanged lines").waitFor();
  assert.equal(await page.getByText("src/example.ts",{exact:true}).count(),1);
  await tool("Comment on src/example.ts −9").click();
  await page.getByRole("dialog").getByText("old",{exact:true}).waitFor();
  await page.getByPlaceholder("Write a comment").fill("Keep the old value");
  await tool("Post comment").click();
  await page.getByLabel("Reviewed: src/example.ts").check();
  await tool("Changed files").click();
  await page.getByText("1/1").waitFor();
  await page.getByPlaceholder("Search files").fill("missing");
  await page.getByText("No matching files").waitFor();
  await tool("Open tool").click();
  await page.getByRole("dialog").getByText("Files").click();
  await page.getByRole("dialog").waitFor({state:"detached"});
  assert.equal(await tool("Canvas").count(),0);
  assert.equal(await tool("File tree").getAttribute("aria-pressed"),"false");
  assert.equal(await page.getByPlaceholder("Search files").isVisible(),false);
  await tool("File tree").click();
  await tool("src").click();
  await tool("example.ts").click();
  await page.locator("code").filter({hasText:"const value = 42;"}).waitFor();
  await tool("Comment on src/example.ts 1").click();
  await page.getByRole("dialog").getByText("const value = 42;",{exact:true}).waitFor();
  await page.getByRole("dialog").getByRole("button",{name:"Cancel"}).click();
  const root=page.getByPlaceholder("Search files").locator("../..").locator("span").first();
  assert.ok((await root.boundingBox()).height>=14);
  for (let i=0;i<8;i++) await tool("z"+i).click();
  await tool("example.ts").click();
  assert.equal(await page.getByRole("tab",{name:"example.ts"}).count(),1);
  assert.equal(await page.getByRole("tab",{name:"example.ts"}).evaluate(el=>{
    const list=el.closest('[role="tablist"]').getBoundingClientRect(),tab=el.getBoundingClientRect();
    return tab.left>=list.left&&tab.right<=list.right;
  }),true);
  await tool("Open tool").click();
  await page.getByRole("dialog").getByText("Already open",{exact:true}).first().waitFor();
  await page.keyboard.press("Escape");
  await tool("File tree").click();
  await tool("src").waitFor({state:"hidden"});
  await tool("Side chat").click();
  const side = page.frameLocator('iframe[title="Side chat"]');
  await side.locator("textarea").first().fill("side draft");
  assert.equal(await page.locator("textarea").first().inputValue(),"main draft");
  await page.getByRole("tab",{name:"example.ts"}).click();
  await page.locator("code").filter({hasText:"const value = 42;"}).waitFor();
  await tool("Side chat").click();
  assert.equal(await side.locator("textarea").first().inputValue(),"side draft");
  for(const status of ["loading","error","done"]){
    publish({type:"chat",session:"one",open:true,from:0,rows:[{kind:"tool",key:"job",status,tool:{kind:"run",title:"Run test"}}],running:status==="loading"});
    const summary=page.getByText("1 tool step",{exact:true});
    await summary.waitFor();
    assert.equal(await page.getByText("Run test").count(),0);
    await summary.click();
    await page.getByText("Run test").waitFor();
    await summary.click();
  }
  publish({type:"chat",session:"one",open:true,from:0,rows:[],running:true,externalRunning:true});
  await page.getByPlaceholder(/Running elsewhere/).waitFor();
  assert.equal(await page.locator("textarea").first().inputValue(),"main draft");
  assert.equal(await tool("Conversation branches").isEnabled(),true);
});

test("browser bounds follow the Agent panel, hiding on tool changes and restoring without navigation", {
  skip: !playwright && 'requires Playwright',
}, async t => {
  const browser = await playwright.chromium.launch({ executablePath:process.env.CHROME_BIN });
  t.after(() => browser.close());
  const page = await browser.newPage({viewport:{width:1080,height:720},locale:"en-US"});
  page.setDefaultTimeout(3000);
  await page.route("**/*", route => {
    const pathname = new URL(route.request().url()).pathname;
    if (pathname === "/") return route.fulfill({contentType:"text/html",body:`<iframe style="position:absolute;top:30px;left:0;width:100%;height:calc(100% - 30px);border:none"></iframe>
      <script>window.actions=[]; const frame=document.querySelector("iframe"); frame.addEventListener("workspace-tool", e => actions.push(e.detail)); frame.src="/__byok-api__/api/remote/agent/index.html?lang=en"</script>`});
    const file = pathname.split("/agent/")[1];
    return file ? route.fulfill({path:fileURLToPath(new URL('../../../crates/remote-client/app/'+file, import.meta.url))}) : route.fulfill({json:{}});
  });
  const prompts=[];
  await page.routeWebSocket("**/*", socket => {
    socket.onMessage(data => {
      const cmd=JSON.parse(data).command;
      if(cmd?.type==="send") prompts.push(cmd.text);
      if(cmd) socket.send('{"type":"done"}'); });
    setTimeout(()=>socket.send(JSON.stringify({type:"overview",cursor:true,reachable:true,workspaces:[{id:"/repo",chats:[{id:"a",label:"test"}]}]})),50);
  });
  await page.goto("http://127.0.0.1:8040/");
  const frame = page.frameLocator("iframe");
  const tool = name => frame.getByRole("button",{name,exact:true});
  await tool("Terminal").click();
  await frame.locator(".xterm").waitFor();
  await frame.locator(".xterm-helper-textarea").press("a");
  await page.waitForFunction(()=>actions.some(a=>a.action==="terminal" && a.value.action==="input" && a.value.data==="a"));
  await tool("Browser").click();
  await frame.getByRole("tab",{name:"Terminal"}).click();
  assert.equal(await page.evaluate(()=>actions.filter(a=>a.action==="terminal"&&a.value.action==="open").length),1);
  const addTab=async name=>{
    await tool("Open tool").click();
    await frame.getByRole("dialog").getByText(name,{exact:true}).click();
    await frame.getByRole("dialog").waitFor({state:"detached"});
  };
  await addTab("Terminal");
  await frame.getByRole("tab",{name:"Terminal 2"}).waitFor();
  await page.waitForFunction(()=>new Set(actions.filter(a=>a.action==="terminal"&&a.value.action==="open").map(a=>a.id)).size===2);
  await tool("Close Terminal 2").click();
  await tool("Close Terminal").click();
  await page.waitForFunction(()=>actions.some(a=>a.action==="terminal" && a.value.action==="close"));
  await tool("Browser").click();
  await frame.getByLabel("Address").fill("localhost:5173");
  await frame.getByLabel("Address").press("Enter");
  const viewport = frame.locator("[data-browser-viewport]");
  const check = async () => {
    const box = await viewport.boundingBox();
    assert.ok(box.width > 250 && box.height > 200);
    await page.waitForFunction(({x,y,width,height}) => {
      const b = actions.at(-1)?.bounds;
      return b && Math.abs(b.x-x)<2 && Math.abs(b.y-y)<2 && Math.abs(b.width-width)<2 && Math.abs(b.height-height)<2;
    },box);
  };
  await check();
  const handle=frame.getByRole("separator",{name:"Resize panel"});
  const start=await handle.boundingBox();
  const before=await viewport.boundingBox();
  await page.mouse.move(start.x+2,start.y+80);
  await page.mouse.down();
  await page.mouse.move(start.x+82,start.y+80,{steps:5});
  await page.mouse.up();
  assert.ok(Math.abs((await viewport.boundingBox()).width-before.width+80)<2);
  await check();
  const draft=frame.locator("textarea").first();
  await draft.fill("change this");
  const select=()=>page.evaluate(()=>document.querySelector("iframe").dispatchEvent(new CustomEvent("workspace-selector-"+actions.find(a=>a.action==="open").id,{detail:{path:"#app > a:nth-of-type(2)",url:"https://example.org/nav"}})));
  await select();
  assert.equal(await frame.getByText("<a>",{exact:true}).count(),0);
  await tool("Comment on element").click();
  await select();
  const dialog=frame.getByRole("dialog");
  await dialog.getByText("https://example.org/nav").waitFor();
  await dialog.getByPlaceholder("Write a comment").fill("Use a shorter label");
  await dialog.getByRole("button",{name:"Post comment"}).click();
  await dialog.waitFor({state:"hidden"});
  assert.equal(await draft.inputValue(),"change this");
  await draft.evaluate(el=>el.setSelectionRange(7,7));
  await tool("Pick element").click();
  assert.equal(await frame.getByText("Click an element. Esc cancels.").count(),0);
  await select();
  await frame.getByText("<a>",{exact:true}).waitFor();
  const editor=frame.locator('[contenteditable="true"]').filter({hasText:"<a>"});
  assert.equal(await editor.textContent(),"change <a>this");
  await page.keyboard.insertText("only ");
  assert.equal(await editor.textContent(),"change <a>only this");
  assert.equal(await frame.getByText("DOM Path",{exact:true}).count(),0);
  await frame.getByText("<a>",{exact:true}).click();
  await frame.getByText("<a>",{exact:true}).waitFor({state:"detached"});
  assert.equal(await draft.inputValue(),"change only this");
  await draft.evaluate(el=>el.setSelectionRange(7,7));
  await tool("Pick element").click();
  await select();
  await editor.waitFor();
  await page.keyboard.press("Backspace");
  assert.equal(await draft.inputValue(),"change only this");
  await draft.evaluate(el=>el.setSelectionRange(7,7));
  await tool("Pick element").click();
  await select();
  await editor.waitFor();
  await page.keyboard.press("Enter");
  await draft.waitFor();
  assert.deepEqual(prompts,["change ⟦DOM Path: #app > a:nth-of-type(2)⟧only this"]);
  await page.setViewportSize({width:950,height:620});
  await check();
  await tool("Files").click();
  await page.waitForFunction(()=>actions.at(-1)?.action === "hide");
  await tool("Browser").click();
  await check();
  assert.equal(await page.evaluate(()=>actions.filter(a=>a.action==="open").length),1);
  await addTab("Browser");
  await frame.getByRole("tab",{name:"Browser 2"}).waitFor();
  const address=frame.getByLabel("Address").filter({visible:true});
  assert.equal(await address.inputValue(),"");
  await address.fill("localhost:5555");
  await address.press("Enter");
  await page.waitForFunction(()=>new Set(actions.filter(a=>a.action==="open").map(a=>a.id)).size===2);
  await frame.getByRole("tab",{name:"Browser",exact:true}).click();
  assert.match(await address.inputValue(),/5173/);
  await tool("Close Browser 2").click();
  await page.waitForFunction(()=>actions.some(a=>a.action==="close"&&a.id===actions.filter(b=>b.action==="open")[1].id));
  assert.equal(await page.evaluate(()=>actions.filter(a=>a.action==="open").length),2);
});
