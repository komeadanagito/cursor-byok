//! Verifies recovery of pending edits after reconnecting to a changed conversation.
import { expect, it, vi } from "vitest";
import { rebase } from "./comments";
vi.mock("./store", () => ({
  activeConnectionTarget: () => ({ mode: "window" }),
}));
it("retains concurrent replies and new notes without reviving a deleted comment", () => {
  const note = {
    id: "a",
    group: "one",
    quote: "hello",
    messages: ["why"],
    resolved: false,
  };
  const pending = { ...note, messages: ["why", "local"] };
  const remote = { ...note, messages: ["why", "phone"], resolved: true };
  const other = { ...note, id: "b" };
  expect(rebase([note], [pending], [remote, other])).toEqual([
    { ...remote, messages: ["why", "phone", "local"] },
    other,
  ]);
  expect(rebase([note], [pending], [other])).toEqual([other]);
  expect(rebase([note], [pending], [pending])).toEqual([pending]);
});

it("moves draft annotations exactly once when its session opens", async () => {
  const note = { id: "a", group: "g", messages: ["draft"], quote: "pending" };
  const setItem = vi.fn();
  vi.stubGlobal("window", { setTimeout: vi.fn(), clearTimeout: vi.fn() });
  vi.stubGlobal("localStorage", {
    getItem: (k: string) =>
      k.includes("draft")
        ? JSON.stringify({ revision: 0, base: [], notes: [note] })
        : null,
    setItem,
  });
  const { promoteDraftComments } = await import("./comments");
  expect(promoteDraftComments("draft", "fresh")).toBe(true);
  expect(JSON.parse(setItem.mock.calls[0][1]).notes).toEqual([note]);
  expect(promoteDraftComments("draft", "fresh")).toBe(false);
  vi.unstubAllGlobals();
});
