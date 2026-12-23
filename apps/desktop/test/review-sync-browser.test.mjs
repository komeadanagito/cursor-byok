//! Exercises review handoff between two clients that share no browser storage.
import test from "node:test";
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
let playwright;
try {
  playwright = createRequire(import.meta.url)("playwright");
} catch (error) {
  if (error.code !== "MODULE_NOT_FOUND") throw error;
}

test(
  "a phone can reply after reconnect without losing desktop edits",
  {
    skip: !playwright && "requires Playwright",
  },
  async (t) => {
    const browser = await playwright.chromium.launch({
      executablePath: process.env.CHROME_BIN,
    });
    t.after(() => browser.close());
    const session = "review-test-" + crypto.randomUUID();
    let revision = 0,
      notes = [];
    const clients = [];
    for (const width of [1080, 390]) {
      const page = await browser.newPage({
        viewport: { width, height: 780 },
        locale: "en-US",
      });
      page.setDefaultTimeout(12500);
      clients.push(page);
      await page.route("**/*", (r) => {
        const file = new URL(r.request().url()).pathname.split("/agent/")[1];
        return file
          ? r.fulfill({
              path: fileURLToPath(
                new URL(
                  "../../../crates/remote-client/app/" + file,
                  import.meta.url,
                ),
              ),
            })
          : r.fulfill({ json: {} });
      });
      await page.routeWebSocket("**/*", (socket) => {
        const send = (o) => socket.send(JSON.stringify(o));
        socket.onMessage((data) => {
          const p = JSON.parse(data);
          if (p.attach)
            send({
              type: "chat",
              session,
              open: true,
              from: 0,
              rows: [{ kind: "human", key: "q1", text: "Review this button" }],
            });
          if (p.command?.type === "comments") {
            const c = p.command;
            assert.equal(c.thread, session);
            if (c.revision !== revision)
              send({ type: "comments", revision, notes });
            else if (c.notes) {
              notes = c.notes;
              send({ type: "comments", revision: ++revision, saved: true });
            } else send({ type: "comments", revision });
          } else if (p.command) send({ type: "done" });
        });
        setTimeout(
          () =>
            send({
              type: "overview",
              cursor: true,
              reachable: true,
              workspaces: [
                {
                  id: "/repo",
                  title: "repo",
                  chats: [{ id: session, label: "main", state: "idle" }],
                },
              ],
            }),
          60,
        );
      });
      await page.goto(
        "http://127.0.0.1:8040/__byok-api__/api/remote/agent/index.html?lang=en",
      );
      await page.getByText("Review this button", { exact: true }).waitFor();
    }
    const [mac, phone] = clients;
    const click = (p, name) =>
      p.getByRole("button", { name, exact: true }).first().click();
    await mac.getByText("Review this button", {exact:true}).click();
    await mac.getByPlaceholder("Write a comment").fill("Use blue");
    await click(mac, "Post comment");
    await click(phone, "Reply");
    await phone.getByPlaceholder("Write a reply").fill("Phone reply");
    await click(phone, "Post reply");
    await mac.locator("[data-comment]").getByText("Phone reply").waitFor();
    await phone.reload();
    await phone.locator("[data-comment]").getByText("Phone reply").waitFor();
    await click(mac, "Resolve");
    await phone
      .getByRole("button", { name: "Reopen", exact: true })
      .first()
      .waitFor();
    await click(mac, "Reopen");
    await click(mac, "Delete comment");
    await click(mac, "Confirm deletion");
    await phone.locator("[data-comment]").waitFor({state:"detached"});
    await phone.reload();
    await phone.getByText("Review this button", { exact: true }).waitFor();
    assert.equal(notes.length, 0);
    assert.equal(await phone.locator("[data-comment]").count(), 0);
  },
);
