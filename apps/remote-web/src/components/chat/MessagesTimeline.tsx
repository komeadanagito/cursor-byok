//! T3 Code centered MessagesTimeline with tail-first windowing, memoized rows, and rAF auto-follow.
import {contextDivider} from "~/lib/conversation";
import {CommentedMessage,highlightSource,locateComment,useComments} from "./ConversationComments";
import { UserText } from "./ElementTag";
import {
  ArrowDownIcon,
  CheckIcon,
  ClockIcon,
  CopyIcon,
  RotateCcwIcon,
  XIcon,
} from "lucide-react";
import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";

import { AssistantBlocks } from "~/components/chat/AssistantBlocks";
import { ThreadFindBar } from "~/components/chat/ThreadFindBar";
import { WorkLogGroup } from "~/components/chat/WorkLog";
import { Button } from "~/components/ui/button";
import { Spinner } from "~/components/ui/primitives";
import { getCopy } from "~/lib/i18n";
import {
  groupTimelineRows,
  matchCheckpointsToGroups,
  type CheckpointItem,
  type GroupedTimelineItem,
  type TranscriptRow,
} from "~/lib/protocol";
import { cn } from "~/lib/utils";
import { isDesktopEmbed } from "~/transport/link";
import { imagePreviewBlob } from "~/transport/images";
import { placeKey, useRemoteStore } from "~/transport/store";

const INITIAL_VISIBLE_GROUPS = 40;
const LOAD_MORE_STEP = 40;

function ImagePreview({ id, label }: { id: string; label: string }) {
  const send = useRemoteStore((s) => s.sendCommand);
  const [preview, setPreview] = useState<Blob | null>(null);
  const [src, setSrc] = useState("");
  const [loading, setLoading] = useState(() => typeof window !== "undefined" && isDesktopEmbed());

  useEffect(() => {
    if (!preview) {
      setSrc("");
      return;
    }
    const url = URL.createObjectURL(preview);
    setSrc(url);
    return () => URL.revokeObjectURL(url);
  }, [preview]);

  useEffect(() => {
    if (!loading) return;
    let active = true;
    void send({ type: "image_preview", id }).then((reply) => {
      if (active && reply.type === "image_preview") setPreview(imagePreviewBlob(reply.bodyBase64));
    }).finally(() => { if (active) setLoading(false); });
    return () => { active = false; };
  }, [loading, send, id]);

  return (
    <button
      type="button"
      aria-busy={loading}
      disabled={loading}
      className="min-h-10 cursor-pointer text-xs underline underline-offset-2"
      onClick={() => src ? setPreview(null) : setLoading(true)}
    >
      {src ? (
        <img src={src} alt={label} className="max-h-[65vh] max-w-full rounded-xl object-contain" />
      ) : loading ? <Spinner /> : label}
    </button>
  );
}

const UserBubble = memo(function UserBubble({
  row,
  checkpoint,
  onViewDiff,
  onRevert,
}: {
  row: TranscriptRow;
  checkpoint?: CheckpointItem;
  onViewDiff: (cp: CheckpointItem) => void;
  onRevert: (cp: CheckpointItem) => void;
}) {
  const locale = useRemoteStore((s) => s.locale);
  const copy = getCopy(locale);
  const [copied, setCopied] = useState(false);

  const handleCopy = async () => {
    if (!row.text) return;
    try {
      await navigator.clipboard.writeText(row.text);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1400);
    } catch {
      // Ignore clipboard failures.
    }
  };

  const [message,...context]=(row.text??"").split(contextDivider);
  const adds = checkpoint?.additions ?? checkpoint?.insertions ?? 0;
  const dels = checkpoint?.deletions ?? 0;
  const cpStat = checkpoint
    ? !checkpoint.afterRef
      ? copy.checkpoints.inProgress
      : checkpoint.filesChanged > 0
        ? copy.checkpoints.stats(checkpoint.filesChanged, adds, dels)
        : copy.checkpoints.noChanges
    : null;

  return (
    <div className="group/user flex flex-col items-end gap-1.5 py-2">
      <div
        className={cn(
          "relative max-w-[84%] rounded-[18px] bg-message px-4 py-2.5 text-[14.5px] leading-relaxed text-message-foreground whitespace-pre-wrap break-words select-text",
          row.status === "sending" && "opacity-75",
        )}
      >
        {row.images ? (
          <div className="flex flex-wrap items-center gap-2">
            <span className="text-xs">{copy.queue.imagesCount(row.images)}</span>
            {row.imageIds?.map((id, index) => (
              <ImagePreview key={id} id={id} label={`${copy.composer.previewImage} ${index + 1}`} />
            ))}
          </div>
        ) : null}
        <UserText text={message}/>
        {context.length>0&&<details className="mt-1 text-xs"><summary className="cursor-pointer text-muted-foreground">{copy.zh?"分支上下文":"Branch context"}</summary>{context.join(contextDivider)}</details>}
      </div>

      <div className="flex items-center gap-2 pr-1 text-[11px] text-muted-foreground">
        {row.text ? (
          <button
            type="button"
            onClick={() => void handleCopy()}
            className="inline-flex cursor-pointer items-center gap-1 rounded-md px-1.5 py-0.5 opacity-0 transition-opacity hover:bg-accent hover:text-foreground group-hover/user:opacity-100"
          >
            {copied ? <CheckIcon className="size-3 text-success" /> : <CopyIcon className="size-3" />}
            <span>{copied ? copy.timeline.copied : copy.timeline.copy}</span>
          </button>
        ) : null}

        {checkpoint ? (
          <div className="inline-flex items-center gap-1.5 rounded-full border border-border/80 bg-card/80 px-2.5 py-0.5 text-[11px] tabular-nums">
            <ClockIcon className="size-3 opacity-70" />
            <span>
              {copy.checkpoints.turn(checkpoint.seq)} · {cpStat}
            </span>
            <button
              type="button"
              onClick={() => onViewDiff(checkpoint)}
              className="cursor-pointer font-medium text-foreground underline-offset-2 hover:underline"
            >
              {copy.checkpoints.viewDiff}
            </button>
            <button
              type="button"
              onClick={() => onRevert(checkpoint)}
              className="inline-flex cursor-pointer items-center gap-0.5 font-medium text-muted-foreground hover:text-foreground"
            >
              <RotateCcwIcon className="size-2.5" />
              <span>{copy.checkpoints.revert}</span>
            </button>
          </div>
        ) : null}
      </div>
    </div>
  );
});

const TodosCard = memo(function TodosCard({ row }: { row: TranscriptRow }) {
  const locale = useRemoteStore((s) => s.locale);
  const copy = getCopy(locale);
  const todos = row.todos ?? [];
  const done = todos.filter((t) => t.state === "completed").length;

  return (
    <section className="my-2 rounded-[16px] border border-border bg-card px-4 py-3">
      <h4 className="text-xs font-semibold text-foreground tabular-nums">
        {copy.timeline.todos(done, todos.length)}
      </h4>
      <ul className="mt-2 space-y-1.5">
        {todos.map((todo, idx) => {
          const isDone = todo.state === "completed";
          const isCancelled = todo.state === "cancelled";
          return (
            <li
              key={idx}
              className={cn(
                "flex items-start gap-2 text-[13px] leading-snug",
                (isDone || isCancelled) && "text-muted-foreground line-through",
              )}
            >
              <span
                className={cn(
                  "mt-0.5 flex size-4 shrink-0 items-center justify-center rounded-full border",
                  isDone
                    ? "border-success bg-success/15 text-success"
                    : isCancelled
                      ? "border-border bg-muted text-muted-foreground"
                      : "border-input bg-background",
                )}
              >
                {isDone ? <CheckIcon className="size-2.5 stroke-[2.5]" /> : null}
                {isCancelled ? <XIcon className="size-2.5" /> : null}
              </span>
              <span className="min-w-0 flex-1">{todo.text}</span>
            </li>
          );
        })}
      </ul>
    </section>
  );
});

const TimelineGroupRow = memo(function TimelineGroupRow({
  group,
  checkpoint,
  isMatched,
  isActiveMatch,
  onViewDiff,
  onRevert,
  onPreviewFile,
}: {
  group: GroupedTimelineItem;
  checkpoint?: CheckpointItem;
  isMatched: boolean;
  isActiveMatch: boolean;
  onViewDiff: (cp: CheckpointItem) => void;
  onRevert: (cp: CheckpointItem) => void;
  onPreviewFile: (path: string) => void;
}) {
  const wrapClass = cn(
    "q-timeline-item rounded-[16px] transition-[background-color,box-shadow] duration-150",
    isActiveMatch
      ? "bg-warning/10 ring-1 ring-warning/50 px-2 -mx-2"
      : isMatched
        ? "bg-warning/5 px-2 -mx-2"
        : undefined,
  );

  if (group.kind === "human") {
    return (
      <div data-group-key={group.key} className={wrapClass}>
        <UserBubble
          row={group.rows[0]}
          checkpoint={checkpoint}
          onViewDiff={onViewDiff}
          onRevert={onRevert}
        />
      </div>
    );
  }
  if (group.kind === "assistant") {
    const blocks = group.rows[0]?.blocks ?? [];
    if (!blocks.length) return null;
    return (
      <div data-group-key={group.key} className={cn("px-1 py-2", wrapClass)}>
        <AssistantBlocks blocks={blocks} />
      </div>
    );
  }
  if (group.kind === "todos") {
    return (
      <div data-group-key={group.key} className={wrapClass}>
        <TodosCard row={group.rows[0]} />
      </div>
    );
  }
  return (
    <div data-group-key={group.key} className={cn(wrapClass, "select-none")}>
      <WorkLogGroup rows={group.rows} onPreviewFile={onPreviewFile} />
    </div>
  );
});

function WorkingTimerRow({ running }: { running: boolean }) {
  const locale = useRemoteStore((s) => s.locale);
  const copy = getCopy(locale);
  const [elapsed, setElapsed] = useState(0);

  useEffect(() => {
    if (!running) {
      setElapsed(0);
      return;
    }
    const startedAt = Date.now();
    const timer = window.setInterval(() => {
      setElapsed(Math.max(1, Math.floor((Date.now() - startedAt) / 1000)));
    }, 1000);
    return () => window.clearInterval(timer);
  }, [running]);

  if (!running) return null;

  return (
    <div className="select-none flex items-center gap-2 py-2 text-[13px] tabular-nums">
      <span className="live-tool-shine select-none font-medium">
        {copy.timeline.working(elapsed > 0 ? elapsed : undefined)}
      </span>
    </div>
  );
}

export function MessagesTimeline() {
  const place = useRemoteStore((s) => s.place);
  const rows = useRemoteStore((s) => s.rows);
  const chat = useRemoteStore((s) => s.chat);
  const loadingThread = useRemoteStore((s) => s.loadingThread);
  const checkpoints = useRemoteStore((s) => s.checkpoints);
  const locale = useRemoteStore((s) => s.locale);
  const threadFindQuery = useRemoteStore((s) => s.threadFindQuery);
  const threadFindIndex = useRemoteStore((s) => s.threadFindIndex);
  const setPreviewFilePath = useRemoteStore((s) => s.setPreviewFilePath);
  const openCheckpointDiff = useRemoteStore((s) => s.openCheckpointDiff);
  const setCheckpointRevertTarget = useRemoteStore((s) => s.setCheckpointRevertTarget);

  const copy = getCopy(locale);
  const threadKey = placeKey(place);
  const scrollerRef = useRef<HTMLDivElement>(null);
  const followRef = useRef(true);
  const followRafRef = useRef<number | null>(null);
  const preserveScrollRef = useRef<{ height: number; top: number } | null>(null);
  const [showJump, setShowJump] = useState(false);
  const [visibleCount, setVisibleCount] = useState(INITIAL_VISIBLE_GROUPS);

  // Reset window size and follow-bottom state whenever switching threads.
  useEffect(() => {
    setVisibleCount(INITIAL_VISIBLE_GROUPS);
    followRef.current = true;
    setShowJump(false);
    preserveScrollRef.current = null;
  }, [threadKey]);

  const groups = useMemo(() => groupTimelineRows(rows), [rows]);
  const discussion = useComments();
  useEffect(()=>()=>{CSS.highlights?.delete("comment-source")},[threadKey]);
  useEffect(() => {
    const jump = (event: Event) => {
      const {id,group} = (event as CustomEvent).detail;
      const index = groups.findIndex(g => g.key === group);
      if (index < 0) {
        useRemoteStore.getState().toast(copy.zh ? "未找到原消息" : "Original message unavailable", "error");
        return;
      }
      followRef.current = false;
      setVisibleCount(count => Math.max(count, groups.length - index));
      requestAnimationFrame(() => {
        const card = scrollerRef.current?.querySelector<HTMLElement>(`[data-comment="${CSS.escape(id)}"]`);
        const source=card?.parentElement?.querySelector<HTMLElement>("[data-group-key]");
        if(source)highlightSource(source,(event as CustomEvent).detail);
        card?.focus({preventScroll:true});
        card?.scrollIntoView({block:"center"});
      });
    };
    const reply = (event: Event) => {
      const group = (event as CustomEvent<string>).detail;
      const index = groups.findIndex(g => g.key === group);
      if (index < 0) return;
      followRef.current = false;
      setVisibleCount(count => Math.max(count, groups.length - index));
      requestAnimationFrame(() => {
        const row = scrollerRef.current?.querySelector<HTMLElement>(`[data-group-key="${CSS.escape(group)}"]`);
        row?.scrollIntoView({block:"center"});
        row?.animate([{ backgroundColor:"rgba(70,145,255,.22)" },{ backgroundColor:"transparent" }], 1500);
      });
    };
    window.addEventListener("review-reply", reply);
    window.addEventListener(locateComment, jump);
    return () => {
      window.removeEventListener("review-reply", reply);
      window.removeEventListener(locateComment, jump);
    };
  }, [groups, copy.zh]);
  const cpMap = useMemo(
    () => matchCheckpointsToGroups(
      groups, checkpoints.filter((cp) => cp.seq <= (chat?.checkpointThrough ?? Infinity)),
    ),
    [groups, checkpoints, chat?.checkpointThrough],
  );

  const matchedKeys = useMemo(() => {
    const q = threadFindQuery.trim().toLowerCase();
    if (!q) return [];
    const out: string[] = [];
    for (const g of groups) {
      const hay = g.rows
        .map((r) => [
          r.text ?? "",
          r.tool?.title ?? "",
          r.tool?.detail ?? "",
          r.tool?.command ?? "",
          r.tool?.output ?? "",
          ...(r.blocks?.flatMap((b) => [b.text ?? "", ...(b.runs?.map((run) => run.text) ?? [])]) ?? []),
        ].join(" "))
        .join(" ")
        .toLowerCase();
      if (hay.includes(q)) out.push(g.key);
    }
    return out;
  }, [groups, threadFindQuery]);

  const matchedSet = useMemo(() => new Set(matchedKeys), [matchedKeys]);
  const activeMatchKey =
    matchedKeys.length > 0 ? matchedKeys[Math.min(threadFindIndex, matchedKeys.length - 1)] : null;

  // If find query matches an earlier hidden group, expand window to reveal it.
  const effectiveVisible = threadFindQuery.trim() ? groups.length : visibleCount;
  const hiddenCount = Math.max(0, groups.length - effectiveVisible);
  const visibleGroups = useMemo(
    () => (hiddenCount > 0 ? groups.slice(hiddenCount) : groups),
    [groups, hiddenCount],
  );

  const loadEarlier = useCallback(() => {
    if (hiddenCount <= 0) return;
    const el = scrollerRef.current;
    if (el) {
      preserveScrollRef.current = { height: el.scrollHeight, top: el.scrollTop };
    }
    setVisibleCount((prev) => prev + LOAD_MORE_STEP);
  }, [hiddenCount]);

  // Preserve visual scroll position when prepending earlier history.
  useLayoutEffect(() => {
    const snap = preserveScrollRef.current;
    const el = scrollerRef.current;
    if (!snap || !el) return;
    preserveScrollRef.current = null;
    const delta = el.scrollHeight - snap.height;
    if (delta > 0) {
      el.scrollTop = snap.top + delta;
    }
  }, [visibleGroups.length]);

  useEffect(() => {
    if (!activeMatchKey || !scrollerRef.current) return;
    const node = scrollerRef.current.querySelector<HTMLElement>(
      `[data-group-key="${CSS.escape(activeMatchKey)}"]`,
    );
    node?.scrollIntoView({ behavior: "smooth", block: "center" });
  }, [activeMatchKey, threadFindIndex]);

  // Coalesce follow-bottom scrolling to one animation frame per tick.
  useEffect(() => {
    if (!followRef.current) return;
    if (followRafRef.current !== null) return;
    followRafRef.current = window.requestAnimationFrame(() => {
      followRafRef.current = null;
      const el = scrollerRef.current;
      if (el && followRef.current) {
        el.scrollTop = el.scrollHeight;
      }
    });
  }, [visibleGroups, chat?.running]);

  useEffect(() => {
    return () => {
      if (followRafRef.current !== null) {
        window.cancelAnimationFrame(followRafRef.current);
      }
    };
  }, []);

  const handleViewDiff = useCallback(
    (cp: CheckpointItem) => {
      void openCheckpointDiff(cp);
    },
    [openCheckpointDiff],
  );

  const handleRevert = useCallback(
    (cp: CheckpointItem) => {
      setCheckpointRevertTarget(cp);
    },
    [setCheckpointRevertTarget],
  );

  const handlePreviewFile = useCallback(
    (path: string) => {
      setPreviewFilePath(path);
    },
    [setPreviewFilePath],
  );

  const handleScroll = () => {
    const el = scrollerRef.current;
    if (!el) return;
    const nearBottom = el.scrollHeight - el.scrollTop - el.clientHeight < 96;
    followRef.current = nearBottom;
    setShowJump(!nearBottom && rows.length > 0);
    if (hiddenCount > 0 && el.scrollTop < 120 && !preserveScrollRef.current) {
      loadEarlier();
    }
  };

  const jumpToBottom = () => {
    const el = scrollerRef.current;
    if (!el) return;
    followRef.current = true;
    setShowJump(false);
    el.scrollTo({ top: el.scrollHeight, behavior: "smooth" });
  };

  return (
    <div className="relative min-h-0 flex-1 overflow-hidden">
      <ThreadFindBar totalMatches={matchedKeys.length} />
      <div
        ref={scrollerRef}
        onScroll={handleScroll}
        className="topbar-scroll-fade h-full overflow-y-auto px-(--workspace-gutter-start) pt-5 pb-6"
      >
        <div className="chat-content-lane space-y-1"
          onMouseDown={(e) => {
            // WebKit can start a drag in a non-selectable row and extend into the next message.
            if (e.target === e.currentTarget ||
                (e.target instanceof Element && e.target.closest(".select-none,.select-text")?.classList.contains("select-none"))) {
              e.preventDefault();
            }
          }}
        >
          {hiddenCount > 0 ? (
            <div className="flex justify-center pb-3">
              <Button variant="glass" size="sm-pill" onClick={loadEarlier}>
                <span>{copy.timeline.loadEarlier(hiddenCount)}</span>
              </Button>
            </div>
          ) : null}

          {loadingThread && groups.length === 0 ? (
            <div className="flex items-center justify-center gap-2 py-16 text-sm text-muted-foreground">
              <Spinner className="size-3.5" />
              <span>{copy.timeline.loadingThread}</span>
            </div>
          ) : groups.length === 0 && !chat?.running ? (
            <div className="py-16 text-center text-sm text-muted-foreground">
              {copy.timeline.emptyConversation}
            </div>
          ) : null}

          {visibleGroups.map((group) => {
            const row = (
            <TimelineGroupRow
              key={group.key}
              group={group}
              checkpoint={cpMap.get(group.key)}
              isMatched={matchedSet.has(group.key)}
              isActiveMatch={activeMatchKey === group.key}
              onViewDiff={handleViewDiff}
              onRevert={handleRevert}
              onPreviewFile={handlePreviewFile}
            />
            );
            return place?.kind === "session" && group.rows[0]?.status !== "sending" ? (
              <CommentedMessage message={group.kind === "human" || group.kind === "assistant"} key={threadKey+":"+group.key} group={group.key} discussion={discussion} zh={copy.zh}>
                {row}
              </CommentedMessage>
            ) : row;
          })}

          <WorkingTimerRow running={Boolean(chat?.running)} />
        </div>
      </div>

      {/* Floating Liquid Glass "Jump to latest" pill */}
      {showJump ? (
        <div className="pointer-events-none absolute inset-x-0 bottom-3 flex justify-center">
          <Button
            variant="glass"
            size="sm-pill"
            onClick={jumpToBottom}
            className="pointer-events-auto shadow-md"
          >
            <ArrowDownIcon className="size-3.5" />
            <span>{copy.timeline.latest}</span>
          </Button>
        </div>
      ) : null}
    </div>
  );
}
