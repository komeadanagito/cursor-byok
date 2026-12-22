//! Verifies that continuing after a CLI rollback follows the new session.
import { expect, it, vi } from "vitest";
import { useRemoteStore } from "./store";

vi.mock("~/lib/theme", () => ({ readStoredTheme: () => "auto", applyThemeToDom: () => "light" }));

it("never offers another thread's cp-1 when a checkpoint diff arrives late", async () => {
  const cp = { id: "cp-1", seq: 1, filesChanged: 1 };
  useRemoteStore.setState({
    ...useRemoteStore.getInitialState(), place: { kind: "session", session: "a" },
    checkpointRevertTarget: cp, checkpoints: [cp],
    sendCommand: async () => ({ type: "checkpoint_diff", id: cp.id, diff: "a only" }),
  });
  const task = useRemoteStore.getState().openCheckpointDiff(cp);
  useRemoteStore.getState().selectSession("b");
  await task;
  expect(useRemoteStore.getState().checkpointRevertTarget).toBeNull();
  expect(useRemoteStore.getState().checkpointDiffTarget).toBeNull();
});

it("returns to the restored agent conversation and follows the new session on send", async () => {
  const cp = { id: "cp-1", seq: 1, filesChanged: 1, prompt: "short…" };
  const sendCommand = vi.fn()
    .mockResolvedValueOnce({ type: "checkpoint_reverted", id: cp.id, session: "a", prompt: "full prompt" })
    .mockResolvedValueOnce({ type: "done", session: "fork" });
  useRemoteStore.setState({
    ...useRemoteStore.getInitialState(), place: { kind: "session", session: "a", agent: "claude_code" },
    diffPanelOpen: true, previewFilePath: "old.ts", gitDiffText: "stale patch", checkpoints: [cp],
    toast: vi.fn(), refreshGit: vi.fn(), refreshCheckpoints: vi.fn(), sendCommand,
  });
  await useRemoteStore.getState().revertCheckpoint(cp, "before", true);
  const state = useRemoteStore.getState();
  expect(state.diffPanelOpen).toBe(false);
  expect(state.previewFilePath).toBeNull();
  expect(state.gitDiffText).toBe("");
  expect(state.refreshGit).toHaveBeenCalledOnce();
  expect(state.draftTextByKey["session:a"]).toBe("full prompt");
  expect(await state.sendPrompt("try again")).toBe(true);
  expect(useRemoteStore.getState().place).toMatchObject({ kind: "session", session: "fork" });
  expect(useRemoteStore.getState().checkpoints).toEqual([]);
});
