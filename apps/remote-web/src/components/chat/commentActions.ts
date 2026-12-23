//! Prepares review prompts and locates the corresponding assistant turn.
import { contextDivider, reviewReference } from "~/lib/conversation";
import type { TranscriptRow } from "~/lib/protocol";
import { placeKey, useRemoteStore } from "~/transport/store";
import { formatComment, type Note } from "./commentModel";

export function commentReply(note: Note, rows: readonly TranscriptRow[]) {
  const reference = reviewReference(note.id);
  let answer: string | undefined;
  for (let i = rows.length - 1; i >= 0; i--) {
    const row = rows[i];
    if (row.kind === "assistant" && !answer) answer = row.key;
    if (row.kind !== "human") continue;
    if (row.text?.split(contextDivider, 1)[0].includes(reference))
      return answer;
    answer = undefined;
  }
}

export function hasCommentReply(note: Note, rows: readonly TranscriptRow[]) {
  return Boolean(commentReply(note, rows));
}

export function showCommentReply(note: Note) {
  const state = useRemoteStore.getState();
  const group = commentReply(note, state.rows);
  if (group) {
    window.dispatchEvent(new CustomEvent("review-reply", { detail: group }));
  } else if (note.forkSession && state.place?.kind === "session") {
    state.selectSession(note.forkSession, state.place);
  }
}

export function submitComments(notes: Note[], fork: boolean) {
  const state = useRemoteStore.getState();
  if (!notes.length || !state.place) return;
  if (fork) {
    if (notes.length !== 1 || state.place.kind !== "session") return;
    state.branchConversation(notes[0].id);
    if (useRemoteStore.getState().place?.kind !== "draft") {
      state.toast(
        state.locale.startsWith("zh")
          ? "当前无法创建对话分支"
          : "Cannot branch this conversation now",
        "error",
      );
      return;
    }
  }
  const current = useRemoteStore.getState();
  const key = placeKey(current.place);
  let draft = current.draftTextByKey[key] ?? "";
  for (const note of notes) {
    const ref = reviewReference(note.id);
    if (!draft.includes(ref))
      draft += (draft ? "\n\n" : "") + ref + " " + formatComment(note);
  }
  current.setDraftText(key, draft);
}
