//! Anchors review notes to code ranges and inspected web elements.
import { useEffect, useRef, useState } from "react";
import { MessageSquarePlus } from "lucide-react";
import { useComments } from "../chat/ConversationComments";

export type Source = {
  kind: "file" | "diff" | "web";
  path: string;
  line?: number;
  end?: number;
  side?: "old" | "new";
  selector?: string;
};
type Draft = { source: Source; quote: string };
const add = "workspace-source-comment";

export function commentOn(source: Source, quote: string) {
  window.dispatchEvent(new CustomEvent(add, { detail: { source, quote } }));
}

export function SourceEditor({ zh }: { zh: boolean }) {
  const [draft, set] = useState<Draft>();
  const ref = useRef<HTMLDialogElement>(null);
  const { save } = useComments();
  useEffect(() => {
    function open(e: Event) {
      set((e as CustomEvent<Draft>).detail);
    }
    window.addEventListener(add, open);
    return () => window.removeEventListener(add, open);
  }, []);
  useEffect(() => {
    if (draft) ref.current?.showModal();
  }, [draft]);
  if (!draft) return null;
  const { source, quote } = draft;
  return (
    <dialog
      ref={ref}
      onClose={() => set(undefined)}
      className="m-auto w-96 max-w-[90vw] rounded-xl border bg-card p-4 text-sm text-foreground shadow-lg backdrop:bg-black/20"
    >
      <form
        className="flex flex-col gap-3"
        onSubmit={(e) => {
          e.preventDefault();
          const text = String(new FormData(e.currentTarget).get("message")).trim();
          if (!text) return;
          const id = crypto.randomUUID();
          if (
            save((all) => [
              ...all,
              { id, group: "source:" + id, quote, source, messages: [text], resolved: false },
            ])
          )
            ref.current?.close();
        }}
      >
        <strong className="truncate">
          {source.path}
          {source.line && ":" + source.line}
          {source.end && "–" + source.end}
        </strong>
        <pre className="max-h-32 overflow-auto rounded bg-secondary p-2 text-xs whitespace-pre-wrap break-all">
          {quote}
        </pre>
        <textarea
          name="message"
          autoFocus
          required
          className="rounded border p-2"
          placeholder={zh ? "写评论" : "Write a comment"}
        />
        <div className="flex justify-end gap-3">
          <button type="button" onClick={() => ref.current?.close()}>
            {zh ? "取消" : "Cancel"}
          </button>
          <button className="rounded-md bg-foreground px-3 py-1 text-background">
            {zh ? "发表评论" : "Post comment"}
          </button>
        </div>
      </form>
    </dialog>
  );
}

function rowOf(node: Node) {
  return (node instanceof Element ? node : node.parentElement)?.closest<HTMLElement>("[data-review-line]");
}

export function selectCode(e: React.MouseEvent) {
  const selection = window.getSelection();
  if (!selection?.rangeCount || selection.isCollapsed) return;
  const range = selection.getRangeAt(0);
  const a = rowOf(range.startContainer),
    b = rowOf(range.endContainer);
  if (!a || !b || !e.currentTarget.contains(a) || !e.currentTarget.contains(b)) return;
  const source = JSON.parse(a.dataset.reviewLine!) as Source;
  const last = JSON.parse(b.dataset.reviewLine!) as Source;
  if (source.path !== last.path || source.side !== last.side || !source.path) return;
  const quote = selection.toString().trim();
  if (quote) commentOn({ ...source, end: a === b ? undefined : last.line }, quote);
}

export function LineNumber({ source, zh, text }: { source: Source; zh: boolean; text: string }) {
  const sign = source.side === "old" ? "−" : source.side === "new" ? "+" : "";
  const label = (zh ? "评论 " : "Comment on ") + source.path + " " + sign + source.line;
  return (
    <button
      type="button"
      aria-label={label}
      title={label}
      className="group sticky left-0 mr-2 inline-flex min-w-12 cursor-pointer items-center justify-end gap-1 bg-card pr-2 text-[11px] text-muted-foreground select-none hover:text-blue-500"
      onClick={() => commentOn(source, text)}
    >
      <MessageSquarePlus size={12} className="opacity-0 group-hover:opacity-100 group-focus:opacity-100" />
      {source.line}
    </button>
  );
}

export function revealCode(source: Source, missing: () => void) {
  const start = Date.now();
  const timer = window.setInterval(() => {
    const { end, ...anchor } = source;
    const rows = Array.from(document.querySelectorAll<HTMLElement>("[data-review-line]"));
    const index = rows.findIndex((row) => {
      const data = JSON.parse(row.dataset.reviewLine!) as Source;
      return (
        row.getClientRects().length &&
        data.path === anchor.path &&
        data.kind === anchor.kind &&
        data.line === anchor.line &&
        data.side === anchor.side
      );
    });
    if (index < 0 && Date.now() - start < 4000) return;
    clearInterval(timer);
    if (index < 0) return missing();
    rows[index]!.scrollIntoView({ block: "center" });
    for (const row of rows.slice(index)) {
      const data = JSON.parse(row.dataset.reviewLine!) as Source;
      if (data.path !== source.path || data.line! > (end ?? source.line!)) break;
      row.animate([{ backgroundColor: "#60a5fa66" }, { backgroundColor: "transparent" }], 2500);
      if (!end || data.line === end) break;
    }
  }, 150);
  return () => clearInterval(timer);
}
