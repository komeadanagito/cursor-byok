//! Formats review context and keeps private highlights out of requests.
import type { Source } from "../layout/sourceComments";
export type Note = {
  id: string;
  group: string;
  offset?: number;
  quote: string;
  messages: string[];
  resolved: boolean;
  highlight?: boolean;
  source?: Source;
  forkSession?: string;
};

export function pendingComments(notes: Note[]) {
  return notes.filter((n) => !n.highlight && !n.resolved);
}

export function locationLabel(source: Source) {
  if (source.kind === "web") return source.path;
  const range = source.end && source.end !== source.line ? "-" + source.end : "";
  return (
    source.path +
    (source.line ? ":" + source.line + range : "") +
    (source.side ? " (" + source.side + ")" : "")
  );
}

export function formatComment(note: Note) {
  return [
    note.source && locationLabel(note.source),
    note.source?.selector,
    "> " + note.quote.replaceAll("\n", "\n> "),
    ...note.messages,
  ]
    .filter(Boolean)
    .join("\n");
}
