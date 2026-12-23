//! Verifies that checkpoint replies select the server's restored session and never overwrite a different thread.
import { beforeEach, expect, it, vi } from "vitest";
import type { RemoteLinkCallbacks } from "./link";
import { useRemoteStore } from "./store";

const tell = vi.fn();
let callbacks: RemoteLinkCallbacks;
vi.mock("~/transport/link", () => ({
  sideWorkspace: () => undefined,
  pairBrowser: async () => ({ status: "paired", id: "desktop", token: "" }),
  RemoteLink: class {
    constructor(_id: string, _token: string, cb: RemoteLinkCallbacks) { callbacks = cb; }
    connect() { callbacks.onOpen(); }
    destroy() { callbacks.onClose(); }
    tell = tell;
  },
}));

vi.mock("~/lib/theme", () => ({ readStoredTheme: () => "auto", applyThemeToDom: () => "light" }));
const cp = { id: "cp-1", seq: 1, prompt: "你好", filesChanged: 0 };
const reply = { type: "checkpoint_reverted", id: cp.id, session: "restored", prompt: "你好" } as const;

beforeEach(() => {
  useRemoteStore.setState({
    ...useRemoteStore.getInitialState(),
    place: { kind: "session", session: "source", agent: "cursor" },
    rows: [1, 2].map((key) => ({ key: String(key), kind: "human", text: "你好" })),
    checkpoints: [cp],
    toast: vi.fn(),
    sendCommand: vi.fn().mockResolvedValue(reply),
  });
});

it("continues and edits in the restored Cursor session even when the turn changed no files", async () => {
  await useRemoteStore.getState().revertCheckpoint(cp, "before", true);
  const state = useRemoteStore.getState();
  expect(state.place).toMatchObject({ session: "restored", agent: "cursor" });
  expect(state.rows).toEqual([]);
  expect(state.checkpoints).toEqual([]);
  expect(state.draftTextByKey).toEqual({ "session:restored": "你好" });
});

it("reattaches the restored session on reconnect even with a stale overview", async () => {
  const state = useRemoteStore.getState();
  await state.boot();
  try {
    const overview = { type: "overview", workspaces: [{ id: "repo", chats: [{ id: "source", agent: "cursor" }] }] };
    callbacks.onMessage(overview);
    expect(tell).toHaveBeenLastCalledWith({ attach: "source" });
    await state.revertCheckpoint(cp, "before", false);
    expect(tell).toHaveBeenCalledWith({ attach: "restored" });
    callbacks.onClose();
    callbacks.onOpen();
    callbacks.onMessage(overview);
    expect(tell).toHaveBeenLastCalledWith({ attach: "restored" });
    expect(useRemoteStore.getState().place).toMatchObject({ session: "restored", workspace: "repo" });
  } finally {
    state.disconnect();
  }
});

it("keeps a newly selected conversation untouched when the old revert completes", async () => {
  const pending = useRemoteStore.getState().revertCheckpoint(cp, "before", true);
  useRemoteStore.getState().selectSession("other");
  await pending;
  expect(useRemoteStore.getState().place).toMatchObject({ session: "other" });
  expect(useRemoteStore.getState().draftTextByKey).toEqual({});
});

it.each(["refreshCheckpoints", "refreshGit"] as const)("%s ignores the previous thread's checkpoint list after switching to the restored branch", async (refresh) => {
  const sendCommand = vi.fn().mockResolvedValue({ type: "checkpoints", items: [cp] });
  useRemoteStore.setState({ sendCommand });
  const pending = useRemoteStore.getState()[refresh]();
  useRemoteStore.getState().selectSession("new-branch");
  await pending;
  expect(useRemoteStore.getState().checkpoints).toEqual([]);
});

it.each(["cursor", null])("does not accept a file-only Cursor reply while the agent is %s", async (agent) => {
  const sendCommand = vi.fn().mockResolvedValue({ ...reply, session: "source" });
  useRemoteStore.setState({ place: { kind: "session", session: "source", agent }, sendCommand });
  await useRemoteStore.getState().revertCheckpoint(cp, "before", true);
  expect(useRemoteStore.getState().toast).not.toHaveBeenCalledWith(expect.anything(), "success");
  expect(useRemoteStore.getState().rows).toHaveLength(2);
});

it("branches into a separate same-agent draft without changing Git, sending or overwriting the parent", async () => {
  const send=vi.fn().mockResolvedValueOnce({type:"refused"}).mockResolvedValue({type:"done",session:"child"});
  useRemoteStore.setState({online:true,loadingThread:false,sendCommand:send,
    overview:{type:"overview",cursor:true,reachable:true,agents:[{id:"codex",available:true}],workspaces:[{id:"/repo",chats:[{id:"source",agent:"codex",label:"original"}]}]},
    place:{kind:"session",session:"source",workspace:"/repo",agent:"codex"},
    rows:[{key:"1",kind:"human",text:"question"},{key:"2",kind:"assistant",blocks:[{runs:[{text:"answer"}]}]},{key:"3",kind:"thinking",text:"private"}],
    draftTextByKey:{"session:source":"unsent","draft:/repo:codex":"other"},
  });
  useRemoteStore.getState().branchConversation();
  expect(send).not.toHaveBeenCalled();
  expect(useRemoteStore.getState().place).toMatchObject({kind:"draft",agent:"codex",workspace:"/repo",worktree:false,branch:null});
  expect(await useRemoteStore.getState().sendPrompt("continue")).toBe(false);
  expect(await useRemoteStore.getState().sendPrompt("continue")).toBe(true);
  expect(send.mock.calls[0][0]).toEqual(send.mock.calls[1][0]);
  expect(send.mock.calls[0][0].text).toMatch(/question[\s\S]*answer/);
  expect(send.mock.calls[0][0].text).not.toContain("private");
  expect(useRemoteStore.getState().place).toMatchObject({session:"child"});
  useRemoteStore.getState().selectSession("source");
  expect(useRemoteStore.getState().rows).toHaveLength(3);
  expect(useRemoteStore.getState().draftTextByKey).toMatchObject({"session:source":"unsent","draft:/repo:codex":"other"});
});
