//! T3 Code centered MessagesTimeline with auto-follow, checkpoints, todos, and work logs.
import {
  ArrowDownIcon,
  CheckIcon,
  ClockIcon,
  CopyIcon,
  RotateCcwIcon,
  XIcon,
} from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";

import { AssistantBlocks } from "~/components/chat/AssistantBlocks";
import { ThreadFindBar } from "~/components/chat/ThreadFindBar";
import { WorkLogGroup } from "~/components/chat/WorkLog";
import { Button } from "~/components/ui/button";
import { getCopy } from "~/lib/i18n";
import {
  groupTimelineRows,
  matchCheckpointsToGroups,
  type CheckpointItem,
  type TranscriptRow,
} from "~/lib/protocol";
import { cn } from "~/lib/utils";
import { useRemoteStore } from "~/transport/store";

function UserBubble({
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
        {row.text}
      </div>

      <div className="flex items-center gap-2 pr-1 text-[11px] text-muted-foreground">
        <button
          type="button"
          onClick={() => void handleCopy()}
          className="inline-flex cursor-pointer items-center gap-1 rounded-md px-1.5 py-0.5 opacity-0 transition-opacity hover:bg-accent hover:text-foreground group-hover/user:opacity-100"
        >
          {copied ? <CheckIcon className="size-3 text-success" /> : <CopyIcon className="size-3" />}
          <span>{copied ? copy.timeline.copied : copy.timeline.copy}</span>
        </button>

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
}

function TodosCard({ row }: { row: TranscriptRow }) {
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
}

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
    <div className="flex items-center gap-2 py-2 text-[13px] tabular-nums">
      <span className="live-tool-shine font-medium">
        {copy.timeline.working(elapsed > 0 ? elapsed : undefined)}
      </span>
    </div>
  );
}

export function MessagesTimeline() {
  const rows = useRemoteStore((s) => s.rows);
  const chat = useRemoteStore((s) => s.chat);
  const checkpoints = useRemoteStore((s) => s.checkpoints);
  const locale = useRemoteStore((s) => s.locale);
  const threadFindQuery = useRemoteStore((s) => s.threadFindQuery);
  const threadFindIndex = useRemoteStore((s) => s.threadFindIndex);
  const setPreviewFilePath = useRemoteStore((s) => s.setPreviewFilePath);
  const openCheckpointDiff = useRemoteStore((s) => s.openCheckpointDiff);
  const setCheckpointRevertTarget = useRemoteStore((s) => s.setCheckpointRevertTarget);

  const copy = getCopy(locale);
  const scrollerRef = useRef<HTMLDivElement>(null);
  const followRef = useRef(true);
  const [showJump, setShowJump] = useState(false);

  const groups = useMemo(() => groupTimelineRows(rows), [rows]);
  const cpMap = useMemo(
    () => matchCheckpointsToGroups(groups, checkpoints),
    [groups, checkpoints],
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

  const activeMatchKey =
    matchedKeys.length > 0 ? matchedKeys[Math.min(threadFindIndex, matchedKeys.length - 1)] : null;

  useEffect(() => {
    if (!activeMatchKey || !scrollerRef.current) return;
    const node = scrollerRef.current.querySelector<HTMLElement>(
      `[data-group-key="${CSS.escape(activeMatchKey)}"]`,
    );
    node?.scrollIntoView({ behavior: "smooth", block: "center" });
  }, [activeMatchKey, threadFindIndex]);

  // Follow bottom smoothly whenever new content streams in
  useEffect(() => {
    const el = scrollerRef.current;
    if (!el || !followRef.current) return;
    el.scrollTop = el.scrollHeight;
  }, [rows, chat?.running]);

  const handleScroll = () => {
    const el = scrollerRef.current;
    if (!el) return;
    const nearBottom = el.scrollHeight - el.scrollTop - el.clientHeight < 96;
    followRef.current = nearBottom;
    setShowJump(!nearBottom && rows.length > 0);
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
        <div className="chat-content-lane space-y-1">
          {groups.length === 0 && !chat?.running ? (
            <div className="py-16 text-center text-sm text-muted-foreground">
              {copy.timeline.emptyConversation}
            </div>
          ) : null}

          {groups.map((group) => {
            const isMatched = matchedKeys.includes(group.key);
            const isActiveMatch = activeMatchKey === group.key;
            const wrapClass = cn(
              "rounded-[16px] transition-[background-color,box-shadow] duration-150",
              isActiveMatch
                ? "bg-warning/10 ring-1 ring-warning/50 px-2 -mx-2"
                : isMatched
                  ? "bg-warning/5 px-2 -mx-2"
                  : undefined,
            );
            if (group.kind === "human") {
              return (
                <div key={group.key} data-group-key={group.key} className={wrapClass}>
                  <UserBubble
                    row={group.rows[0]}
                    checkpoint={cpMap.get(group.key)}
                    onViewDiff={(cp) => void openCheckpointDiff(cp)}
                    onRevert={(cp) => setCheckpointRevertTarget(cp)}
                  />
                </div>
              );
            }
            if (group.kind === "assistant") {
              const blocks = group.rows[0]?.blocks ?? [];
              if (!blocks.length) return null;
              return (
                <div key={group.key} data-group-key={group.key} className={cn("px-1 py-2", wrapClass)}>
                  <AssistantBlocks blocks={blocks} />
                </div>
              );
            }
            if (group.kind === "todos") {
              return (
                <div key={group.key} data-group-key={group.key} className={wrapClass}>
                  <TodosCard row={group.rows[0]} />
                </div>
              );
            }
            return (
              <div key={group.key} data-group-key={group.key} className={wrapClass}>
                <WorkLogGroup
                  rows={group.rows}
                  onPreviewFile={(path) => setPreviewFilePath(path)}
                />
              </div>
            );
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
