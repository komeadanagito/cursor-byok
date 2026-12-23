//! Keeps shared discussion threads beside the messages they reference.
import {
  dismissals,
  passage,
  ReviewPopup,
  trackSelection,
} from "./SentenceReview";
import {
  Bookmark,
  MessageSquareQuote,
  X,
  GitFork,
  Check,
  CornerDownRight,
  MessageSquarePlus,
  MessagesSquare,
  Trash2,
} from "lucide-react";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { useRemoteStore } from "~/transport/store";

import { useSyncedComments } from "~/transport/comments";
import {
  formatComment,
  locationLabel,
  pendingComments,
  type Note,
} from "./commentModel";
import {
  hasCommentReply,
  showCommentReply,
  submitComments,
} from "./commentActions";
export { formatComment, type Note };
export const locateComment = "locate-conversation-comment";
const button =
  "inline-flex items-center gap-1 rounded-md px-1.5 py-1 text-xs text-muted-foreground hover:bg-secondary hover:text-foreground cursor-pointer";

// Row keys locate the message; the offset distinguishes repeated phrases within it.
export function highlightSource(root: HTMLElement, note: Note) {
  if (!CSS.highlights) return;
  CSS.highlights.delete("comment-source");
  const range = sourceRange(root, note);
  if (range) CSS.highlights.set("comment-source", new Highlight(range));
}
function sourceRange(root: HTMLElement, note: Pick<Note, "offset" | "quote">) {
  const text = root.textContent ?? "";
  if (!note.quote) return;
  let start = note.offset ?? 0;
  if (!text.startsWith(note.quote, start)) {
    start = text.indexOf(note.quote);
    if (start < 0 || text.indexOf(note.quote, start + 1) >= 0) return;
  }
  const end = start + note.quote.length;
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  const range = document.createRange();
  let pos = 0;
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    const next = pos + (node.textContent?.length ?? 0);
    if (pos <= start && start < next) range.setStart(node, start - pos);
    if (end <= next) {
      range.setEnd(node, end - pos);
      return range;
    }
    pos = next;
  }
}

export function useComments() {
  return useSyncedComments<Note>();
}
type Discussion = ReturnType<typeof useComments>;

function ReplyLink({ note, zh }: { note: Note; zh: boolean }) {
  const linked = useRemoteStore((s) => hasCommentReply(note, s.rows));
  return (
    <>
      {linked && (
        <button className={button} onClick={() => showCommentReply(note)}>
          {zh ? "查看回答" : "View answer"}
        </button>
      )}
      {note.forkSession && (
        <button
          className={button}
          onClick={() => {
            const state = useRemoteStore.getState();
            state.selectSession(note.forkSession!, state.place ?? undefined);
          }}
        >
          {zh ? "查看分支" : "Open fork"}
        </button>
      )}
    </>
  );
}

export function CommentIndex({ zh }: { zh: boolean }) {
  const discussion = useComments();
  const { notes } = discussion;
  const [selected, setSelected] = useState<string[]>([]);
  const [opened, setOpened] = useState("");
  const pending = pendingComments(notes);
  const batch = pending.filter((n) => selected.includes(n.id));
  return (
    <div className="mb-2 max-h-[40vh] shrink-0 overflow-y-auto border-b pb-2">
      <div className="flex flex-wrap items-center gap-1 px-1 py-1 text-xs text-muted-foreground">
        <MessagesSquare size={13} />
        {zh ? "评论和收藏" : "Review"} · {notes.length}
        {pending.length > 0 && (
          <button
            className={button + " ml-auto"}
            onClick={() =>
              setSelected(
                batch.length === pending.length ? [] : pending.map((n) => n.id),
              )
            }
          >
            {batch.length === pending.length
              ? zh
                ? "取消"
                : "Clear"
              : zh
                ? "全选"
                : "Select all"}
          </button>
        )}
      </div>
      {batch.length > 0 && (
        <button
          className="mb-1 w-full rounded-md bg-primary px-2 py-1 text-xs text-primary-foreground"
          onClick={() => {
            submitComments(batch, false);
            setSelected([]);
          }}
        >
          {zh ? "插入对话" : "Add to draft"} · {batch.length}
        </button>
      )}
      {notes.map((note) => (
        <div key={note.id}>
          <div className="flex items-center gap-1 pl-1">
            {note.highlight ? (
              <Bookmark size={13} className="shrink-0 text-amber-500" />
            ) : note.resolved ? (
              <Check size={13} className="shrink-0" />
            ) : (
              <input
                type="checkbox"
                aria-label={
                  (zh ? "选择评论 " : "Select comment ") + note.messages[0]
                }
                checked={selected.includes(note.id)}
                onChange={(e) =>
                  setSelected(
                    e.target.checked
                      ? [...selected, note.id]
                      : selected.filter((id) => id !== note.id),
                  )
                }
              />
            )}
            <button
              className="min-w-0 flex-1 cursor-pointer rounded-lg px-1 py-1.5 text-left hover:bg-secondary"
              onClick={() => {
                if (note.source) setOpened(opened === note.id ? "" : note.id);
                else
                  window.dispatchEvent(
                    new CustomEvent(locateComment, { detail: note }),
                  );
              }}
            >
              <span className="block truncate">{note.messages[0]}</span>
              {!note.highlight && (
                <span className="block truncate text-xs text-muted-foreground">
                  {note.source ? locationLabel(note.source) : note.quote}
                </span>
              )}
            </button>
          </div>
          {note.source && opened === note.id && (
            <>
              <button
                className={button}
                onClick={() =>
                  window.dispatchEvent(
                    new CustomEvent(locateComment, { detail: note }),
                  )
                }
              >
                {zh ? "定位原文" : "View source"}
              </button>
              <CommentedMessage
                group={note.group}
                discussion={{ ...discussion, notes: [note] }}
                zh={zh}
                sourceOnly
              >
                {null}
              </CommentedMessage>
            </>
          )}
        </div>
      ))}
    </div>
  );
}
export function CommentedMessage({
  message = false,
  sourceOnly = false,
  children,
  group,
  discussion,
  zh,
}: {
  message?: boolean;
  sourceOnly?: boolean;
  children: ReactNode;
  group: string;
  discussion: Discussion;
  zh: boolean;
}) {
  const [deleting, setDeleting] = useState<string>();
  const [editor, setEditor] = useState<{
    quote: string;
    offset?: number;
    reply?: string;
  } | null>(null);
  const [target, setTarget] = useState<{
    quote: string;
    offset: number;
    range: Range;
  }>();
  const [text, setText] = useState("");
  const { notes, save } = discussion;
  const source = useRef<HTMLDivElement>(null);
  const pins = useRef(new Map<string, HTMLButtonElement>());
  useEffect(() => {
    if (!CSS.highlights || !source.current) return;
    const root = source.current;
    const position = () => {
      let bottom = 0;
      const anchors = notes
        .filter((n) => pins.current.has(n.id))
        .sort((a, b) => (a.offset ?? 0) - (b.offset ?? 0));
      for (const note of anchors) {
        const rect = sourceRange(root, note)?.getClientRects()[0];
        const pin = pins.current.get(note.id)!;
        const top = Math.max(
          bottom,
          rect ? rect.top - root.getBoundingClientRect().top : 0,
        );
        pin.style.top = top + "px";
        bottom = top + 18;
      }
    };
    const observer = new ResizeObserver(position);
    if (pins.current.size) observer.observe(root);
    const ranges = notes
      .filter((n) => n.group === group && n.highlight)
      .map((n) => sourceRange(root, n))
      .filter((range) => range !== undefined);
    if (!ranges.length) return () => observer.disconnect();
    const marks = CSS.highlights.get("saved-review") ?? new Highlight();
    ranges.forEach((r) => marks.add(r));
    CSS.highlights.set("saved-review", marks);
    return () => {
      observer.disconnect();
      ranges.forEach((r) => marks.delete(r));
    };
  }, [group, notes, children]);
  const dismissed = useRef(false);
  function close() {
    if (target) window.getSelection()?.removeAllRanges();
    setEditor(null);
    setText("");
    setTarget(undefined);
  }
  function choose(point?: React.MouseEvent) {
    const root = source.current;
    if (!root || !message || editor) return;
    const picked = passage(root, point);
    if (!picked) return;
    const range = sourceRange(root, picked);
    if (!range) return;
    if (
      point &&
      !Array.from(range.getClientRects()).some(
        (r) =>
          point.clientX >= r.left &&
          point.clientX <= r.right &&
          point.clientY >= r.top &&
          point.clientY <= r.bottom,
      )
    )
      return;
    window.dispatchEvent(new Event("review-editor"));
    setTarget({ ...picked, range });
    if (point) setEditor(picked);
  }
  const form = editor && (
    <form
      className={
        editor.reply
          ? "my-2 rounded-xl border bg-card p-2"
          : "w-72 max-w-full p-1"
      }
      onSubmit={(e) => {
        e.preventDefault();
        const message = text.trim();
        if (!message) return;
        if (
          save((all) =>
            editor.reply
              ? all.map((n) =>
                  n.id === editor.reply
                    ? { ...n, messages: [...n.messages, message] }
                    : n,
                )
              : [
                  ...all,
                  {
                    id: crypto.randomUUID(),
                    group,
                    quote: editor.quote,
                    offset: editor.offset,
                    messages: [message],
                    resolved: false,
                  },
                ],
          )
        ) {
          close();
        }
      }}
    >
      <textarea
        autoFocus
        rows={2}
        className="w-full resize-y p-2 text-sm outline-none"
        placeholder={
          editor.reply
            ? zh
              ? "写回复"
              : "Write a reply"
            : zh
              ? "写评论"
              : "Write a comment"
        }
        value={text}
        onChange={(e) => setText(e.target.value)}
      />
      <div className="flex justify-end gap-2">
        <button
          type="button"
          className={button}
          onClick={() => {
            close();
          }}
        >
          {zh ? "取消" : "Cancel"}
        </button>
        <button
          className="cursor-pointer rounded-md bg-foreground px-2.5 py-1 text-xs text-background disabled:opacity-40"
          disabled={!text.trim()}
        >
          {editor.reply
            ? zh
              ? "回复"
              : "Post reply"
            : zh
              ? "发表评论"
              : "Post comment"}
        </button>
      </div>
    </form>
  );
  const add = zh ? "添加评论" : "Add comment";
  return (
    <div className="group/comment relative">
      <div
        ref={source}
        onTouchEnd={() => requestAnimationFrame(() => choose())}
        onPointerDown={(e) => {
          dismissed.current = dismissals.has(e.nativeEvent);
        }}
        onMouseDown={(e) => {
          if (message && !editor && e.button === 0)
            trackSelection(e, () => choose());
        }}
        onMouseUp={() => choose()}
        onKeyUp={() => choose()}
        onClick={(e) => {
          if (!dismissed.current && window.getSelection()?.isCollapsed)
            choose(e);
        }}
      >
        {children}
      </div>
      {target && (
        <ReviewPopup range={target.range} close={close} label={add}>
          {editor ? (
            form
          ) : (
            <>
              <button
                className={button}
                onClick={() =>
                  setEditor({ quote: target.quote, offset: target.offset })
                }
              >
                <MessageSquarePlus size={14} />
                {add}
              </button>
              <button
                className={button}
                onClick={() => {
                  const { quote, offset } = target;
                  if (
                    save((all) => [
                      ...all,
                      {
                        id: crypto.randomUUID(),
                        group,
                        quote,
                        offset,
                        messages: [quote],
                        resolved: false,
                        highlight: true,
                      },
                    ])
                  )
                    close();
                }}
              >
                <Bookmark size={14} />
                {zh ? "高亮收藏" : "Highlight"}
              </button>
              <button
                className={button}
                aria-label={zh ? "取消选中" : "Clear selection"}
                onClick={close}
              >
                <X size={14} />
              </button>
            </>
          )}
        </ReviewPopup>
      )}
      {notes
        .filter((n) => n.group === group && !!n.source === sourceOnly)
        .map((n) =>
          n.highlight ? (
            <button
              key={n.id}
              ref={(pin) => {
                if (pin) pins.current.set(n.id, pin);
                else pins.current.delete(n.id);
              }}
              data-comment={n.id}
              className="absolute -left-4 top-0 cursor-pointer rounded p-0.5 text-amber-500 hover:bg-amber-400/15"
              aria-label={zh ? "取消收藏" : "Remove highlight"}
              title={n.quote}
              onClick={() =>
                save((all) => all.filter((item) => item.id !== n.id))
              }
            >
              <Bookmark size={14} fill="currentColor" />
            </button>
          ) : (
            <div
              key={n.id}
              data-comment={n.id}
              className="my-1 rounded-xl border bg-card px-3 py-2 text-[13px] focus:ring-2 focus:ring-blue-400 focus:outline-none"
              tabIndex={-1}
            >
              <div className="flex items-center gap-2">
                <blockquote
                  className="min-w-0 flex-1 truncate border-l-2 border-blue-400 pl-2 text-xs text-muted-foreground"
                  title={n.quote}
                >
                  {n.quote}
                </blockquote>
                <button
                  disabled={editor?.reply === n.id}
                  className={button}
                  onClick={() =>
                    save((all) =>
                      all.map((item) =>
                        item.id === n.id
                          ? { ...item, resolved: !item.resolved }
                          : item,
                      ),
                    )
                  }
                >
                  <Check size={13} />
                  {n.resolved
                    ? zh
                      ? "重新打开"
                      : "Reopen"
                    : zh
                      ? "解决"
                      : "Resolve"}
                </button>
              </div>
              <ReplyLink note={n} zh={zh} />
              {!n.resolved && (
                <>
                  {n.messages.map((m, i) => (
                    <p
                      key={i}
                      className="flex gap-1.5 py-1 whitespace-pre-wrap break-all"
                    >
                      {i > 0 && (
                        <CornerDownRight
                          size={14}
                          className="shrink-0 text-muted-foreground"
                        />
                      )}
                      {m}
                    </p>
                  ))}
                  <div className="flex flex-wrap gap-1">
                    <button
                      className={button}
                      disabled={!!editor}
                      onClick={() => setEditor({ quote: n.quote, reply: n.id })}
                    >
                      {zh ? "回复" : "Reply"}
                    </button>
                    <button
                      className={button}
                      onClick={() => submitComments([n], false)}
                    >
                      <MessageSquareQuote size={13} />
                      {zh ? "插入对话" : "Insert into chat"}
                    </button>
                    <button
                      className={button}
                      onClick={() => submitComments([n], true)}
                    >
                      <GitFork size={13} />
                      {zh ? "独立分支" : "Fork discussion"}
                    </button>
                    {deleting === n.id ? (
                      <div
                        className="ml-auto flex items-center gap-1"
                        onKeyDown={(e) => {
                          if (e.key === "Escape") setDeleting(undefined);
                        }}
                      >
                        <button
                          autoFocus
                          className={button}
                          onClick={() => setDeleting(undefined)}
                        >
                          {zh ? "取消" : "Cancel"}
                        </button>
                        <button
                          className={button + " text-destructive"}
                          onClick={() => {
                            if (
                              save((all) =>
                                all.filter((item) => item.id !== n.id),
                              )
                            ) {
                              setDeleting(undefined);
                              if (editor?.reply === n.id) close();
                            }
                          }}
                        >
                          {zh ? "确认删除" : "Confirm deletion"}
                        </button>
                      </div>
                    ) : (
                      <button
                        className={button + " ml-auto"}
                        aria-label={zh ? "删除评论" : "Delete comment"}
                        onClick={() => setDeleting(n.id)}
                      >
                        <Trash2 size={13} />
                      </button>
                    )}
                  </div>
                  {editor?.reply === n.id && form}
                </>
              )}
            </div>
          ),
        )}
    </div>
  );
}
