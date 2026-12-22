//! Checks that image uploads preserve bytes and never submit a partial prompt on failure.
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import type { CommandReply } from "~/lib/protocol";
import { useRemoteStore } from "~/transport/store";

vi.mock("~/lib/theme", () => ({ readStoredTheme: () => "auto", applyThemeToDom: () => "light" }));

const send = vi.fn<(cmd: Record<string, unknown>) => Promise<CommandReply>>();
const toast = vi.fn();
const photo = () => new File(["test"], "photo.png", { type: "image/png" });
const decode = vi.fn(async () => ({ width: 300, height: 600, close: vi.fn() }));
const draft = { "session:codex:one": "look" };

beforeEach(() => {
  vi.stubGlobal("createImageBitmap", decode);
  send.mockResolvedValue({ type: "done" });
  useRemoteStore.setState({
    ...useRemoteStore.getInitialState(),
    place: { kind: "session", session: "codex:one", agent: "codex" },
    draftTextByKey: draft,
    sendCommand: send,
    toast,
    locale: "en",
  });
});

afterEach(() => {
  vi.resetAllMocks();
  vi.unstubAllGlobals();
});

it("preserves original bytes across chunk boundaries and sends image IDs in selection order", async () => {
  const chunk = 96 * 1024;
  const bytes = new Uint8Array(chunk + 1);
  bytes.set([254, 255], chunk - 1);
  const file = new File([bytes], "screen.png", { type: "image/png" });
  expect(await useRemoteStore.getState().sendPrompt("look", [file, photo()])).toBe(true);
  const [first, last, next, prompt] = send.mock.calls.map(([cmd]) => cmd);
  expect(last).toMatchObject({ id: first.id, offset: chunk, final: true });
  expect(atob(String(first.data)).charCodeAt(chunk - 1)).toBe(254);
  expect(atob(String(last.data)).charCodeAt(0)).toBe(255);
  expect(next.id).not.toBe(first.id);
  expect(prompt).toEqual({ type: "send", text: "look", images: [first.id, next.id] });
});

it("keeps the draft and uploads nothing when the second image cannot be decoded", async () => {
  decode.mockResolvedValueOnce({ width: 10, height: 10, close: vi.fn() }).mockRejectedValueOnce(new Error("bad image"));
  expect(await useRemoteStore.getState().sendPrompt("look", [photo(), photo()])).toBe(false);
  expect(send).not.toHaveBeenCalled();
  expect(toast).toHaveBeenCalledWith(expect.stringMatching(/image/i), "error");
  expect(useRemoteStore.getState().draftTextByKey).toEqual(draft);
});

it("cancels all staged uploads after a rejected chunk and leaves the draft intact", async () => {
  send.mockResolvedValueOnce({ type: "done" }).mockResolvedValueOnce({ type: "refused", code: "image_busy" });
  expect(await useRemoteStore.getState().sendPrompt("look", [photo(), photo()])).toBe(false);
  const commands = send.mock.calls.map(([cmd]) => cmd);
  expect(commands.slice(2)).toEqual(commands.slice(0, 2).map(({ id }) => ({ type: "image_cancel", id })));
  expect(useRemoteStore.getState().draftTextByKey).toEqual(draft);
});
