//! Synchronizes one revisioned discussion per conversation across paired devices.
import { useSyncExternalStore } from "react";
import { activeConnectionTarget, placeKey, useRemoteStore } from "./store";

type Note = {
  id: string;
  group: string;
  quote: string;
  messages: string[];
  forkSession?: string;
};
type Snapshot = { revision: number; base: Note[]; notes: Note[] };
const same = (a: unknown, b: unknown) =>
  JSON.stringify(a) === JSON.stringify(b);

export function rebase(base: Note[], local: Note[], remote: Note[]): Note[] {
  const before = new Map(base.map((n) => [n.id, n]));
  const edits = new Map(local.map((n) => [n.id, n]));
  const merged: Note[] = [];
  for (const note of remote) {
    const old = before.get(note.id);
    const edit = edits.get(note.id);
    edits.delete(note.id);
    if (!old) {
      merged.push(note);
      continue;
    }
    if (!edit) continue;
    const changes = Object.fromEntries(
      Object.entries(edit).filter(
        ([key, value]) =>
          key !== "messages" && !same(value, old[key as keyof Note]),
      ),
    );
    const replies = edit.messages.slice(old.messages.length);
    const delivered = same(
      note.messages.slice(
        old.messages.length,
        old.messages.length + replies.length,
      ),
      replies,
    );
    merged.push({
      ...note,
      ...changes,
      messages: delivered ? note.messages : [...note.messages, ...replies],
    });
  }
  return [
    ...merged,
    ...Array.from(edits.values()).filter((n) => !before.has(n.id)),
  ];
}

function machine() {
  const target = activeConnectionTarget();
  return target.mode === "mobile" ? target.machineId : "window";
}
function discussion(thread: string, draft = false) {
  const host = machine();
  const key = "queryone.review." + JSON.stringify([host, thread, draft]);
  let state: Snapshot = { revision: 0, base: [], notes: [] };
  try {
    const cached = localStorage.getItem(key);
    if (cached) state = JSON.parse(cached);
  } catch {
    /* storage unavailable */
  }
  const listeners = new Set<() => void>();
  let timer: number | undefined;
  let busy = false;
  function publish(next: Snapshot) {
    localStorage.setItem(key, JSON.stringify(next));
    state = next;
    listeners.forEach((fn) => fn());
  }
  function schedule(delay: number) {
    window.clearTimeout(timer);
    if (!draft && (listeners.size || !same(state.notes, state.base)))
      timer = window.setTimeout(sync, delay);
  }
  async function sync() {
    if (busy || draft) return;
    const store = useRemoteStore.getState();
    if (host !== machine()) return;
    if (store.chat?.session === thread && store.chat.readOnly) return;
    if (!store.online) {
      schedule(2500);
      return;
    }
    busy = true;
    const { revision, notes, base } = state;
    const dirty = !same(notes, base);
    let delay = 3000;
    try {
      const reply = await store.sendCommand({
        type: "comments",
        thread,
        revision,
        notes: dirty ? notes : undefined,
      });
      if (reply.type !== "comments") {
        delay =
          reply.type === "refused" && reply.code === "read_only" ? -1 : 30000;
        return;
      }
      if (reply.saved)
        publish({ revision: reply.revision, base: notes, notes: state.notes });
      else if (reply.notes) {
        const latest = reply.notes as Note[];
        publish({
          revision: reply.revision,
          base: latest,
          notes: rebase(base, state.notes, latest),
        });
      }
      if (!same(state.notes, state.base)) delay = 0;
    } catch {
      delay = 10000;
    } finally {
      busy = false;
      if (delay >= 0) schedule(delay);
    }
  }
  return {
    read: () => state.notes,
    subscribe(fn: () => void) {
      listeners.add(fn);
      if (listeners.size === 1) schedule(0);
      return () => {
        listeners.delete(fn);
        if (!listeners.size) schedule(0);
      };
    },
    save(update: (notes: Note[]) => Note[]) {
      try {
        publish({ ...state, notes: update(state.notes) });
        schedule(0);
        return true;
      } catch {
        const store = useRemoteStore.getState();
        store.toast(
          store.locale.startsWith("zh")
            ? "无法保存本地评论"
            : "Could not save local comment",
          "error",
        );
        return false;
      }
    },
  };
}
const discussions = new Map<string, ReturnType<typeof discussion>>();
function get(thread: string, draft = false) {
  const key = JSON.stringify([machine(), thread, draft]);
  if (!discussions.has(key)) discussions.set(key, discussion(thread, draft));
  return discussions.get(key)!;
}
export function linkCommentFork(
  session: string,
  id: string,
  forkSession: string,
) {
  get(session).save((notes) =>
    notes.map((n) => (n.id === id ? { ...n, forkSession } : n)),
  );
}
export function useSyncedComments<T extends Note>() {
  const place = useRemoteStore((s) => s.place);
  const channel =
    place?.kind === "session" ? get(place.session) : get(placeKey(place), true);
  const notes = useSyncExternalStore(
    channel.subscribe,
    channel.read,
    channel.read,
  );
  return {
    notes: notes as T[],
    save: (update: (notes: T[]) => T[]) =>
      channel.save((rows) => update(rows as T[])),
  };
}

export function promoteDraftComments(key: string, session: string) {
  const draft = get(key, true);
  const pending = draft.read();
  if (!pending.length) return false;
  const saved = get(session).save((current) => rebase([], pending, current));
  return saved && draft.save(() => []);
}
