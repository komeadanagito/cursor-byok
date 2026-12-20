//! T3 Code DiffPanelShell (inline right panel on desktop / Sheet on mobile) for Git Changes & Checkpoints.
import {
  CheckCircle2Icon,
  ClockIcon,
  GitBranchIcon,
  GitCommitHorizontalIcon,
  RefreshCwIcon,
  RotateCcwIcon,
  Trash2Icon,
  XIcon,
} from "lucide-react";
import { useState } from "react";

import { Badge } from "~/components/ui/badge";
import { Button } from "~/components/ui/button";
import { Input, Sheet, Spinner } from "~/components/ui/primitives";
import { getCopy } from "~/lib/i18n";
import { cn } from "~/lib/utils";
import { useRemoteStore } from "~/transport/store";

function UnifiedDiffView({ diff, emptyLabel }: { diff: string; emptyLabel: string }) {
  if (!diff.trim()) {
    return (
      <div className="flex flex-1 items-center justify-center p-8 text-xs text-muted-foreground">
        {emptyLabel}
      </div>
    );
  }

  const lines = diff.split("\n");
  return (
    <pre className="min-h-0 flex-1 overflow-auto bg-code px-0 py-2 font-mono text-[11.5px] leading-[1.6] select-text">
      {lines.map((line, i) => {
        const isMeta =
          line.startsWith("+++") ||
          line.startsWith("---") ||
          line.startsWith("diff --git") ||
          line.startsWith("index ") ||
          line.startsWith("new file");
        const isHunk = line.startsWith("@@");
        const isAdd = !isMeta && line.startsWith("+");
        const isDel = !isMeta && line.startsWith("-");

        return (
          <div
            key={i}
            className={cn(
              "px-3 whitespace-pre",
              isMeta && "text-muted-foreground/75",
              isHunk && "bg-info/10 text-info-foreground font-medium",
              isAdd && "bg-diff-addition text-diff-addition-foreground",
              isDel && "bg-diff-deletion text-diff-deletion-foreground",
              !isMeta && !isHunk && !isAdd && !isDel && "text-foreground/85",
            )}
          >
            {line || " "}
          </div>
        );
      })}
    </pre>
  );
}

function statusBadgeStyle(status: string): string {
  switch (status) {
    case "A":
    case "?":
      return "text-diff-addition-foreground bg-diff-addition";
    case "D":
      return "text-diff-deletion-foreground bg-diff-deletion";
    default:
      return "text-info-foreground bg-info/12";
  }
}

function DiffPanelBody() {
  const locale = useRemoteStore((s) => s.locale);
  const diffTab = useRemoteStore((s) => s.diffTab);
  const gitStatus = useRemoteStore((s) => s.gitStatus);
  const gitDiffPath = useRemoteStore((s) => s.gitDiffPath);
  const gitDiffText = useRemoteStore((s) => s.gitDiffText);
  const gitDiffTruncated = useRemoteStore((s) => s.gitDiffTruncated);
  const loadingGit = useRemoteStore((s) => s.loadingGit);
  const loadingDiff = useRemoteStore((s) => s.loadingDiff);
  const checkpoints = useRemoteStore((s) => s.checkpoints);

  const setDiffPanelOpen = useRemoteStore((s) => s.setDiffPanelOpen);
  const setDiffTab = useRemoteStore((s) => s.setDiffTab);
  const refreshGit = useRemoteStore((s) => s.refreshGit);
  const loadGitDiff = useRemoteStore((s) => s.loadGitDiff);
  const commitGit = useRemoteStore((s) => s.commitGit);
  const removeWorktree = useRemoteStore((s) => s.removeWorktree);
  const openCheckpointDiff = useRemoteStore((s) => s.openCheckpointDiff);
  const setCheckpointRevertTarget = useRemoteStore((s) => s.setCheckpointRevertTarget);

  const copy = getCopy(locale);
  const [commitMessage, setCommitMessage] = useState("");
  const [committing, setCommitting] = useState(false);
  const [removingWt, setRemovingWt] = useState(false);

  const files = gitStatus?.files ?? [];

  const handleCommit = async (push: boolean) => {
    if (!commitMessage.trim() || committing) return;
    setCommitting(true);
    const ok = await commitGit(commitMessage, push);
    setCommitting(false);
    if (ok) setCommitMessage("");
  };

  const handleRemoveWt = async () => {
    if (removingWt) return;
    setRemovingWt(true);
    await removeWorktree(files.length > 0);
    setRemovingWt(false);
  };

  return (
    <div className="flex h-full min-h-0 flex-col bg-background text-foreground">
      {/* T3 Code DiffPanel Header */}
      <div className="flex h-[var(--workspace-topbar-height)] shrink-0 items-center justify-between gap-2 border-b border-border px-3.5">
        <div className="inline-flex rounded-full bg-secondary p-0.5">
          <button
            type="button"
            onClick={() => setDiffTab("changes")}
            className={cn(
              "inline-flex cursor-pointer items-center gap-1.5 rounded-full px-3 py-1 text-xs font-medium transition-all",
              diffTab === "changes"
                ? "bg-card text-foreground shadow-xs dark:bg-white/12 dark:shadow-none"
                : "text-muted-foreground hover:text-foreground",
            )}
          >
            <span>{copy.diff.changesTab}</span>
            {files.length > 0 ? (
              <span className="tabular-nums opacity-75">{files.length}</span>
            ) : null}
          </button>
          <button
            type="button"
            onClick={() => setDiffTab("checkpoints")}
            className={cn(
              "inline-flex cursor-pointer items-center gap-1.5 rounded-full px-3 py-1 text-xs font-medium transition-all",
              diffTab === "checkpoints"
                ? "bg-card text-foreground shadow-xs dark:bg-white/12 dark:shadow-none"
                : "text-muted-foreground hover:text-foreground",
            )}
          >
            <span>{copy.diff.checkpointsTab}</span>
            {checkpoints.length > 0 ? (
              <span className="tabular-nums opacity-75">{checkpoints.length}</span>
            ) : null}
          </button>
        </div>

        <div className="flex items-center gap-1">
          <Button
            variant="ghost-muted"
            size="icon-sm-pill"
            title={copy.diff.refresh}
            disabled={loadingGit}
            onClick={() => void refreshGit()}
          >
            <RefreshCwIcon className={cn("size-3.5", loadingGit && "animate-spin")} />
          </Button>
          <Button
            variant="ghost-muted"
            size="icon-sm-pill"
            aria-label="Close"
            onClick={() => setDiffPanelOpen(false)}
          >
            <XIcon className="size-4" />
          </Button>
        </div>
      </div>

      {/* Tab 1: Git Changes */}
      {diffTab === "changes" ? (
        loadingGit && !gitStatus ? (
          <div className="flex flex-1 items-center justify-center gap-2 text-xs text-muted-foreground">
            <Spinner />
            <span>{copy.diff.refresh}…</span>
          </div>
        ) : !gitStatus?.isRepo ? (
          <div className="flex flex-1 items-center justify-center p-8 text-center text-xs text-muted-foreground">
            {copy.diff.notRepo}
          </div>
        ) : (
          <div className="flex min-h-0 flex-1 flex-col">
            {/* Branch & Worktree strip */}
            <div className="flex shrink-0 items-center justify-between gap-2 border-b border-border/70 bg-muted/40 px-3.5 py-2">
              <div className="flex min-w-0 items-center gap-2">
                <Badge variant="outline" className="font-mono">
                  <GitBranchIcon className="size-3" />
                  <span className="truncate">{gitStatus.branch || "HEAD"}</span>
                </Badge>
                {gitStatus.ahead ? (
                  <span className="font-mono text-[11px] text-muted-foreground tabular-nums">
                    ↑{gitStatus.ahead}
                  </span>
                ) : null}
                {gitStatus.behind ? (
                  <span className="font-mono text-[11px] text-muted-foreground tabular-nums">
                    ↓{gitStatus.behind}
                  </span>
                ) : null}
                {gitStatus.isWorktree ? <Badge variant="info">Worktree</Badge> : null}
              </div>

              {gitStatus.isWorktree ? (
                <Button
                  variant="ghost-destructive"
                  size="xs"
                  disabled={removingWt}
                  onClick={() => void handleRemoveWt()}
                >
                  <Trash2Icon className="size-3" />
                  <span>{copy.diff.removeWorktree}</span>
                </Button>
              ) : null}
            </div>

            {files.length === 0 ? (
              <div className="flex flex-1 flex-col items-center justify-center gap-2 p-8 text-center text-xs text-muted-foreground">
                <CheckCircle2Icon className="size-6 text-success/80" />
                <span>{copy.diff.clean}</span>
              </div>
            ) : (
              <>
                {/* File list */}
                <div className="max-h-44 shrink-0 overflow-y-auto border-b border-border p-1.5">
                  <button
                    type="button"
                    onClick={() => void loadGitDiff(null)}
                    className={cn(
                      "flex w-full cursor-pointer items-center justify-between rounded-lg px-2.5 py-1.5 text-left text-xs transition-colors hover:bg-accent",
                      gitDiffPath === null && "bg-accent font-medium text-foreground",
                    )}
                  >
                    <span>{copy.diff.allFiles}</span>
                    <span className="tabular-nums text-muted-foreground">{files.length}</span>
                  </button>
                  {files.map((file) => {
                    const active = gitDiffPath === file.path;
                    return (
                      <button
                        key={file.path}
                        type="button"
                        onClick={() => void loadGitDiff(file.path)}
                        className={cn(
                          "flex w-full cursor-pointer items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-xs transition-colors hover:bg-accent",
                          active && "bg-accent font-medium text-foreground",
                        )}
                      >
                        <span
                          className={cn(
                            "inline-flex size-4 shrink-0 items-center justify-center rounded font-mono text-[10px] font-semibold",
                            statusBadgeStyle(file.status),
                          )}
                        >
                          {file.status}
                        </span>
                        <span className="min-w-0 flex-1 truncate font-mono text-[11.5px]">
                          {file.path}
                        </span>
                        <span className="inline-flex shrink-0 items-center gap-1 font-mono text-[11px] tabular-nums">
                          {file.added ? (
                            <span className="text-diff-addition-foreground">+{file.added}</span>
                          ) : null}
                          {file.deleted ? (
                            <span className="text-diff-deletion-foreground">-{file.deleted}</span>
                          ) : null}
                        </span>
                      </button>
                    );
                  })}
                </div>

                {/* Unified diff viewer */}
                <div className="relative flex min-h-0 flex-1 flex-col">
                  {loadingDiff ? (
                    <div className="flex flex-1 items-center justify-center gap-2 text-xs text-muted-foreground">
                      <Spinner />
                    </div>
                  ) : (
                    <UnifiedDiffView diff={gitDiffText} emptyLabel={copy.diff.emptyDiff} />
                  )}
                  {gitDiffTruncated ? (
                    <div className="border-t border-border bg-muted/60 px-3 py-1 text-[11px] text-muted-foreground">
                      {copy.diff.truncated}
                    </div>
                  ) : null}
                </div>

                {/* Commit & Push bar */}
                <div className="shrink-0 space-y-2 border-t border-border bg-card p-3">
                  <Input
                    value={commitMessage}
                    onChange={(e) => setCommitMessage(e.target.value)}
                    placeholder={copy.diff.commitPlaceholder}
                    className="h-8 text-xs"
                    onKeyDown={(e) => {
                      if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) {
                        e.preventDefault();
                        void handleCommit(false);
                      }
                    }}
                  />
                  <div className="flex items-center justify-end gap-2">
                    <Button
                      size="sm-pill"
                      variant="outline"
                      disabled={!commitMessage.trim() || committing}
                      onClick={() => void handleCommit(false)}
                    >
                      <GitCommitHorizontalIcon className="size-3.5" />
                      <span>{copy.diff.commit}</span>
                    </Button>
                    <Button
                      size="sm-pill"
                      disabled={!commitMessage.trim() || committing}
                      onClick={() => void handleCommit(true)}
                    >
                      <span>{copy.diff.commitPush}</span>
                    </Button>
                  </div>
                </div>
              </>
            )}
          </div>
        )
      ) : (
        /* Tab 2: Turn Checkpoints */
        <div className="min-h-0 flex-1 overflow-y-auto p-3">
          {checkpoints.length === 0 ? (
            <div className="flex h-full items-center justify-center p-8 text-center text-xs text-muted-foreground">
              {copy.checkpoints.empty}
            </div>
          ) : (
            <div className="space-y-2">
              {[...checkpoints].reverse().map((cp) => {
                const adds = cp.additions ?? cp.insertions ?? 0;
                const dels = cp.deletions ?? 0;
                const meta = !cp.afterRef
                  ? copy.checkpoints.inProgress
                  : cp.filesChanged > 0
                    ? copy.checkpoints.stats(cp.filesChanged, adds, dels)
                    : copy.checkpoints.noChanges;
                return (
                  <div
                    key={cp.id}
                    className="rounded-[16px] border border-border bg-card p-3.5 transition-colors hover:border-input"
                  >
                    <div className="flex items-center justify-between gap-2 text-xs">
                      <span className="inline-flex items-center gap-1.5 font-semibold text-foreground">
                        <ClockIcon className="size-3.5 text-muted-foreground" />
                        <span>{copy.checkpoints.turn(cp.seq)}</span>
                      </span>
                      <span className="font-mono text-[11px] text-muted-foreground tabular-nums">
                        {meta}
                      </span>
                    </div>
                    {cp.prompt ? (
                      <p className="mt-1.5 line-clamp-2 text-xs leading-relaxed text-muted-foreground">
                        {cp.prompt}
                      </p>
                    ) : null}
                    <div className="mt-2.5 flex items-center gap-2">
                      <Button
                        size="xs-pill"
                        variant="outline"
                        onClick={() => void openCheckpointDiff(cp)}
                      >
                        {copy.checkpoints.viewDiff}
                      </Button>
                      <Button
                        size="xs-pill"
                        variant="ghost-muted"
                        onClick={() => setCheckpointRevertTarget(cp)}
                      >
                        <RotateCcwIcon className="size-3" />
                        <span>{copy.checkpoints.revert}</span>
                      </Button>
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </div>
      )}
    </div>
  );
}

export function DiffPanel() {
  const diffPanelOpen = useRemoteStore((s) => s.diffPanelOpen);
  const setDiffPanelOpen = useRemoteStore((s) => s.setDiffPanelOpen);

  if (!diffPanelOpen) return null;

  return (
    <>
      {/* Desktop T3 Code inline right panel */}
      <aside className="hidden h-full w-[42vw] min-w-[360px] max-w-[560px] shrink-0 border-l border-border lg:block">
        <DiffPanelBody />
      </aside>

      {/* Tablet / Mobile slide-over Sheet */}
      <div className="lg:hidden">
        <Sheet open={diffPanelOpen} onOpenChange={setDiffPanelOpen} side="right">
          <DiffPanelBody />
        </Sheet>
      </div>
    </>
  );
}
