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

import { Mark, Counts, FileTree, UnifiedDiffView } from "./Review";
import { PanelRight, FileCode2 } from "lucide-react";
import { useSyncExternalStore } from "react";

export function DiffPanelBody({ desktop = false }: { desktop?: boolean }) {
  const [tree, setTree] = useState(!desktop);
  const [reviewed, setReviewed] = useState(new Set<string>());
  const progress = {
    reviewed,
    toggle: (path: string) =>
      setReviewed((before) => {
        const next = new Set(before);
        if (!next.delete(path)) next.add(path);
        return next;
      }),
  };
  const [form, setForm] = useState(false);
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

  const commitGit = useRemoteStore((s) => s.commitGit);
  const removeWorktree = useRemoteStore((s) => s.removeWorktree);
  const openCheckpointDiff = useRemoteStore((s) => s.openCheckpointDiff);
  const setCheckpointRevertTarget = useRemoteStore((s) => s.setCheckpointRevertTarget);

  const copy = getCopy(locale);
  const [commitMessage, setCommitMessage] = useState("");
  const [committing, setCommitting] = useState(false);
  const [removingWt, setRemovingWt] = useState(false);

  const files = gitStatus?.files ?? [];

  const selected = files.find((f) => f.path === gitDiffPath);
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
      {(!desktop || diffTab === "checkpoints") && (
        <div className="flex h-10 shrink-0 items-center justify-between gap-2 border-b border-border px-3.5">
          <div className="inline-flex rounded-md bg-secondary p-0.5">
            <button
              type="button"
              onClick={() => setDiffTab("changes")}
              className={cn(
                "inline-flex cursor-pointer items-center gap-1.5 rounded-md px-3 py-1 text-xs font-medium transition-all",
                diffTab === "changes"
                  ? "bg-card text-foreground shadow-xs dark:bg-white/12 dark:shadow-none"
                  : "text-muted-foreground hover:text-foreground",
              )}
            >
              <span>{copy.diff.changesTab}</span>
              {files.length > 0 ? <span className="tabular-nums opacity-75">{files.length}</span> : null}
            </button>
            <button
              type="button"
              onClick={() => setDiffTab("checkpoints")}
              className={cn(
                "inline-flex cursor-pointer items-center gap-1.5 rounded-md px-3 py-1 text-xs font-medium transition-all",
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
            {!desktop && (
              <Button
                variant="ghost-muted"
                size="icon-sm-pill"
                aria-label="Close"
                onClick={() => setDiffPanelOpen(false)}
              >
                <XIcon className="size-4" />
              </Button>
            )}
          </div>
        </div>
      )}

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
            <div className="flex shrink-0 items-center flex-wrap gap-2 border-b border-border/70 px-3 py-2">
              <div className="flex min-w-0 items-center gap-2">
                <span className="text-xs">{copy.zh ? "未提交" : "Uncommitted"}</span>
                <Counts files={files} />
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
              <div className="ml-auto flex items-center gap-2">
                {desktop && checkpoints.length > 0 && (
                  <button
                    title={copy.diff.checkpointsTab}
                    className="cursor-pointer p-1"
                    onClick={() => setDiffTab("checkpoints")}
                  >
                    <ClockIcon size={14} />
                  </button>
                )}
                {desktop && (
                  <button
                    title={copy.diff.refresh}
                    disabled={loadingGit}
                    className="cursor-pointer p-1"
                    onClick={() => {
                      setReviewed(new Set());
                      void refreshGit();
                    }}
                  >
                    <RefreshCwIcon size={14} className={loadingGit ? "animate-spin" : ""} />
                  </button>
                )}
                <Button size="xs" disabled={!files.length} onClick={() => setForm(!form)}>
                  {copy.diff.commit}
                </Button>
                <button
                  aria-label={copy.zh ? "更改的文件" : "Changed files"}
                  aria-pressed={tree}
                  onClick={() => setTree(!tree)}
                  className="cursor-pointer rounded p-1.5 hover:bg-secondary aria-pressed:bg-secondary"
                >
                  <PanelRight size={15} />
                </button>
              </div>
            </div>

            {files.length === 0 ? (
              <div className="flex flex-1 flex-col items-center justify-center gap-2 p-8 text-center text-xs text-muted-foreground">
                <CheckCircle2Icon className="size-6 text-success/80" />
                <span>{copy.diff.clean}</span>
              </div>
            ) : (
              <>
                <div className="flex min-h-0 flex-1">
                  <div className="flex min-w-0 flex-1 flex-col bg-card">
                    <div className="flex items-center gap-2 border-b px-3">
                      <button
                        onClick={() => setTree(!tree)}
                        title={selected?.path}
                        className="flex min-w-0 flex-1 cursor-pointer items-center gap-2 py-2 text-xs hover:bg-muted"
                      >
                        <FileCode2 className="size-4 shrink-0 text-muted-foreground" />
                        <span className="truncate text-left" dir="rtl">
                          <bdi>{selected?.path ?? copy.diff.allFiles}</bdi>
                        </span>
                        {selected && <Counts files={[selected]} />}
                      </button>
                      {selected && <Mark path={selected.path} progress={progress} />}
                    </div>
                    {/* Unified diff viewer */}
                    <div className="relative flex min-h-0 flex-1 flex-col">
                      {loadingDiff ? (
                        <div className="flex flex-1 items-center justify-center gap-2 text-xs text-muted-foreground">
                          <Spinner />
                        </div>
                      ) : (
                        <UnifiedDiffView
                          path={gitDiffPath}
                          zh={copy.zh}
                          diff={gitDiffText}
                          emptyLabel={copy.diff.emptyDiff}
                        />
                      )}
                      {gitDiffTruncated ? (
                        <div className="border-t border-border bg-muted/60 px-3 py-1 text-[11px] text-muted-foreground">
                          {copy.diff.truncated}
                        </div>
                      ) : null}
                    </div>
                  </div>
                  {tree && <FileTree progress={progress} files={files} zh={copy.zh} />}
                </div>
                {form && (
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
                )}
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
                      <span className="font-mono text-[11px] text-muted-foreground tabular-nums">{meta}</span>
                    </div>
                    {cp.prompt ? (
                      <p className="mt-1.5 line-clamp-2 text-xs leading-relaxed text-muted-foreground">
                        {cp.prompt}
                      </p>
                    ) : null}
                    <div className="mt-2.5 flex items-center gap-2">
                      <Button size="xs-pill" variant="outline" onClick={() => void openCheckpointDiff(cp)}>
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

function subscribe(change: () => void) {
  const media = window.matchMedia("(min-width: 48rem)");
  media.addEventListener("change", change);
  return () => media.removeEventListener("change", change);
}

export function DiffPanel() {
  const open = useRemoteStore((s) => s.diffPanelOpen);
  const toggle = useRemoteStore((s) => s.setDiffPanelOpen);
  const wide = useSyncExternalStore(
    subscribe,
    () => window.matchMedia("(min-width: 48rem)").matches,
    () => false,
  );
  if (!open || wide) return null;
  return (
    <Sheet open={open} onOpenChange={toggle} side="right">
      <DiffPanelBody />
    </Sheet>
  );
}
