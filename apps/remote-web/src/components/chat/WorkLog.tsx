//! T3 Code WorkLog & ShellCommandBlock components for thinking, tool calls, and folded steps.
import {
  AlertCircleIcon,
  BrainIcon,
  ChevronRightIcon,
  EyeIcon,
  FileCode2Icon,
  FilePenLineIcon,
  LayersIcon,
  SearchIcon,
  TerminalIcon,
  WrenchIcon,
} from "lucide-react";
import { memo, useState } from "react";

import { getCopy } from "~/lib/i18n";
import type { TranscriptRow } from "~/lib/protocol";
import { cn } from "~/lib/utils";
import { useRemoteStore } from "~/transport/store";

function toolIcon(row: TranscriptRow) {
  if (row.status === "error") {
    return <AlertCircleIcon className="size-3.5 text-destructive" />;
  }
  if (row.kind === "thinking") {
    return <BrainIcon className="size-3.5 text-icon-muted" />;
  }
  switch (row.tool?.kind) {
    case "edit":
      return <FilePenLineIcon className="size-3.5 text-icon-muted" />;
    case "run":
      return <TerminalIcon className="size-3.5 text-icon-muted" />;
    case "read":
      return <FileCode2Icon className="size-3.5 text-icon-muted" />;
    case "search":
      return <SearchIcon className="size-3.5 text-icon-muted" />;
    default:
      return <WrenchIcon className="size-3.5 text-icon-muted" />;
  }
}

function ShellCommandBlock({
  command,
  output,
}: {
  command?: string;
  output?: string;
}) {
  return (
    <div className="mt-1.5 overflow-hidden rounded-[12px] border border-border bg-code text-xs select-text">
      {command ? (
        <div className="flex items-baseline gap-2 bg-foreground/[0.04] px-3 py-1.5 font-mono text-foreground/90">
          <span aria-hidden="true" className="text-muted-foreground select-none">
            $
          </span>
          <span className="min-w-0 flex-1 break-all whitespace-pre-wrap">{command}</span>
        </div>
      ) : null}
      {output ? (
        <pre className="max-h-72 overflow-auto border-t border-border/80 px-3 py-2 font-mono text-[11.5px] leading-relaxed text-foreground/85 whitespace-pre-wrap break-words first:border-t-0">
          {output}
        </pre>
      ) : null}
    </div>
  );
}

function WorkLogStepRow({
  row,
  onPreviewFile,
}: {
  row: TranscriptRow;
  onPreviewFile: (path: string) => void;
}) {
  const locale = useRemoteStore((s) => s.locale);
  const copy = getCopy(locale);
  const [expanded, setExpanded] = useState(false);

  const isRunning = row.status === "loading";
  const isError = row.status === "error";
  const tool = row.tool;

  const title =
    row.kind === "thinking"
      ? row.wait ||
        (isRunning || row.seconds === undefined
          ? copy.timeline.thinking
          : copy.timeline.thought(row.seconds))
      : tool?.title || row.kind;

  const detail = tool?.detail;
  const output = tool?.output ?? (row.kind !== "thinking" ? row.text : row.text);
  const command = tool?.command && tool.command !== tool.title ? tool.command : undefined;
  const hasBody = Boolean(command || output);

  return (
    <div className="py-0.5">
      <div
        role={hasBody ? "button" : undefined}
        tabIndex={hasBody ? 0 : undefined}
        onClick={hasBody ? () => setExpanded((v) => !v) : undefined}
        onKeyDown={
          hasBody
            ? (e) => {
                if (e.key === "Enter" || e.key === " ") {
                  e.preventDefault();
                  setExpanded((v) => !v);
                }
              }
            : undefined
        }
        className={cn(
          "group/step flex min-h-6 items-center gap-2 rounded-lg px-1.5 py-0.5 text-[13px] leading-relaxed transition-colors select-none",
          hasBody && "cursor-pointer hover:bg-accent/65",
        )}
      >
        <span className="flex size-4 shrink-0 items-center justify-center">{toolIcon(row)}</span>

        <div className="flex min-w-0 flex-1 items-baseline gap-1.5 truncate">
          <span
            className={cn(
              "shrink-0 font-medium",
              isError
                ? "text-destructive"
                : isRunning
                  ? "live-tool-shine"
                  : "text-secondary-label",
            )}
          >
            {title}
          </span>
          {detail ? (
            <span className="min-w-0 truncate font-mono text-[12px] text-muted-foreground/85">
              {detail}
            </span>
          ) : null}
        </div>

        {/* +added / -removed diff stat pills */}
        {tool?.added || tool?.removed ? (
          <span className="inline-flex shrink-0 items-center gap-1 font-mono text-[11px] tabular-nums">
            {tool.added ? (
              <span className="text-diff-addition-foreground">+{tool.added}</span>
            ) : null}
            {tool.removed ? (
              <span className="text-diff-deletion-foreground">-{tool.removed}</span>
            ) : null}
          </span>
        ) : null}

        {tool?.path ? (
          <button
            type="button"
            title={copy.timeline.previewFile}
            onClick={(e) => {
              e.stopPropagation();
              onPreviewFile(tool.path!);
            }}
            className="inline-flex shrink-0 cursor-pointer items-center gap-1 rounded-md px-1.5 py-0.5 text-[11px] font-medium text-muted-foreground opacity-0 transition-opacity hover:bg-accent hover:text-foreground group-hover/step:opacity-100"
          >
            <EyeIcon className="size-3" />
            <span className="hidden sm:inline">{copy.timeline.previewFile}</span>
          </button>
        ) : null}

        {hasBody ? (
          <ChevronRightIcon
            className={cn(
              "size-3.5 shrink-0 text-icon-muted transition-transform duration-150",
              expanded && "rotate-90",
            )}
          />
        ) : null}
      </div>

      {expanded && hasBody ? (
        <div className="pl-6 pr-1 pb-1">
          {row.kind === "thinking" && output ? (
            <div className="mt-1 max-h-64 overflow-auto rounded-[12px] border border-border/70 bg-muted/50 px-3 py-2 text-xs leading-relaxed text-muted-foreground whitespace-pre-wrap select-text">
              {output}
            </div>
          ) : (
            <ShellCommandBlock command={command} output={output} />
          )}
        </div>
      ) : null}
    </div>
  );
}

/** T3 Code grouped WorkLog section: collapses 3+ finished steps behind a clean summary row. */
export const WorkLogGroup = memo(function WorkLogGroup({
  rows,
  onPreviewFile,
}: {
  rows: TranscriptRow[];
  onPreviewFile: (path: string) => void;
}) {
  const locale = useRemoteStore((s) => s.locale);
  const copy = getCopy(locale);
  const hasActive = rows.some((r) => r.status === "loading" || r.status === "error");
  const shouldFoldByDefault = rows.length >= 4 && !hasActive;
  const [open, setOpen] = useState(!shouldFoldByDefault);

  if (rows.length < 4 || hasActive) {
    return (
      <div className="space-y-0.5 py-1">
        {rows.map((row) => (
          <WorkLogStepRow key={row.key} row={row} onPreviewFile={onPreviewFile} />
        ))}
      </div>
    );
  }

  return (
    <div className="py-1">
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        className="flex w-full cursor-pointer items-center gap-2 rounded-lg px-1.5 py-1 text-[13px] text-secondary-label transition-colors hover:bg-accent/65 hover:text-foreground select-none"
      >
        <LayersIcon className="size-3.5 shrink-0 text-icon-muted" />
        <span className="font-medium tabular-nums">{copy.timeline.stepsSummary(rows.length)}</span>
        <ChevronRightIcon
          className={cn(
            "size-3.5 shrink-0 text-icon-muted transition-transform duration-150",
            open && "rotate-90",
          )}
        />
      </button>
      {open ? (
        <div className="mt-0.5 ml-3 border-l border-border/80 pl-2.5">
          {rows.map((row) => (
            <WorkLogStepRow key={row.key} row={row} onPreviewFile={onPreviewFile} />
          ))}
        </div>
      ) : null}
    </div>
  );
});
