//! T3 Code 52px Liquid Glass WorkspacePageHeader with WorkspaceBreadcrumb and action controls.
import { useEffect, useState } from "react";
import { CommentIndex, locateComment, useComments } from "../chat/ConversationComments";
import {
  MessagesSquare,
  ArrowRightLeftIcon,
  GitBranchIcon,
  GitCompareArrowsIcon,
  HistoryIcon,
  PanelLeftIcon,
  SearchIcon,
} from "lucide-react";

import { AgentIcon } from "~/components/brand/AgentIcon";
import { MobileHeaderMenu } from "~/components/mobile/MobileHeaderMenu";
import { Badge } from "~/components/ui/badge";
import { Button } from "~/components/ui/button";
import { getCopy } from "~/lib/i18n";
import { projectAgents, workspaceOfSession } from "~/lib/protocol";
import { cn, workspaceTitle } from "~/lib/utils";
import { isDesktopEmbed } from "~/transport/link";
import { useRemoteStore } from "~/transport/store";

export function WorkspaceHeader() {
  const overview = useRemoteStore((s) => s.overview);
  const place = useRemoteStore((s) => s.place);
  const chat = useRemoteStore((s) => s.chat);
  const checkpoints = useRemoteStore((s) => s.checkpoints);
  const gitStatus = useRemoteStore((s) => s.gitStatus);
  const sidebarOpen = useRemoteStore((s) => s.sidebarOpen);
  const diffPanelOpen = useRemoteStore((s) => s.diffPanelOpen);
  const locale = useRemoteStore((s) => s.locale);

  const setSidebarOpen = useRemoteStore((s) => s.setSidebarOpen);
  const setMobileSidebarOpen = useRemoteStore((s) => s.setMobileSidebarOpen);
  const setDiffPanelOpen = useRemoteStore((s) => s.setDiffPanelOpen);
  const setDiffTab = useRemoteStore((s) => s.setDiffTab);
  const setHandoffOpen = useRemoteStore((s) => s.setHandoffOpen);
  const setCommandPaletteOpen = useRemoteStore((s) => s.setCommandPaletteOpen);
  const setThreadFindOpen = useRemoteStore((s) => s.setThreadFindOpen);

  const { notes } = useComments();
  const [review,setReview]=useState(false);
  useEffect(()=>{
    const close=()=>setReview(false);
    close();
    window.addEventListener("review-editor",close);
    window.addEventListener(locateComment,close);
    window.addEventListener("review-reply",close);
    return ()=>{
      window.removeEventListener("review-editor",close);
      window.removeEventListener(locateComment,close);
      window.removeEventListener("review-reply",close);
    };
  },[place]);
  const copy = getCopy(locale);
  const desktopEmbed = isDesktopEmbed();

  const workspace =
    place?.kind === "session"
      ? workspaceOfSession(overview, place.session) ??
        overview?.workspaces.find((w) => w.id === place.workspace) ??
        null
      : place?.kind === "draft"
        ? overview?.workspaces.find((w) => w.id === place.workspace) ?? null
        : null;

  const sessionSummary =
    place?.kind === "session"
      ? workspace?.chats.find((c) => c.id === place.session) ?? null
      : null;

  const activeAgent = chat?.agent ?? place?.agent ?? sessionSummary?.agent ?? null;
  const threadTitle =
    place?.kind === "draft"
      ? copy.newThread
      : sessionSummary?.label?.trim() || (place ? copy.untitled : "");

  const canHandoff =
    place?.kind === "session" && projectAgents(overview, workspace?.id).length > 1;

  const changedCount = gitStatus?.files?.length ?? 0;
  const totalAdded = gitStatus?.files?.reduce((acc, f) => acc + (f.additions), 0) ?? 0;
  const totalDeleted = gitStatus?.files?.reduce((acc, f) => acc + (f.deletions), 0) ?? 0;
  const branchLabel =
    gitStatus?.branch ||
    sessionSummary?.branch ||
    (place?.kind === "draft" && place.worktree ? place.branch || "worktree" : null);

  return (
    <>
    <header
      className={cn(
        "surface-glass sticky top-0 z-30 flex min-h-[var(--workspace-topbar-height)] shrink-0 items-center justify-between gap-1.5 border-b border-border/75 px-2.5 pt-[env(safe-area-inset-top)] sm:gap-3 sm:px-(--workspace-gutter-start)",
        desktopEmbed && !sidebarOpen && "md:pl-[136px]",
      )}
    >
      {/* Left: Sidebar trigger + T3 Code Breadcrumb */}
      <div className="flex min-w-0 flex-1 items-center gap-1.5 sm:gap-2">
        <Button
          variant="ghost"
          size="icon-sm-pill"
          className="q-capsule md:hidden"
          aria-label={copy.toggleSidebar}
          onClick={() => setMobileSidebarOpen(true)}
        >
          <PanelLeftIcon className="size-4" />
        </Button>

        {!sidebarOpen ? (
          <Button
            variant="ghost"
            size="icon-sm-pill"
            className="q-capsule hidden md:inline-flex"
            aria-label={copy.toggleSidebar}
            onClick={() => setSidebarOpen(true)}
          >
            <PanelLeftIcon className="size-4" />
          </Button>
        ) : null}

        <nav aria-label="Breadcrumb" className="min-w-0 flex-1">
          <ol className="flex min-w-0 items-center gap-1.5 text-sm sm:gap-2">
            {workspace ? (
              <li className="flex min-w-0 shrink-0 items-center gap-1 font-medium text-muted-foreground sm:gap-1.5">
                <span className="max-w-[88px] truncate min-[390px]:max-w-[130px] sm:max-w-[200px]">
                  {workspaceTitle(workspace)}
                </span>
              </li>
            ) : null}
            {workspace && threadTitle ? (
              <li aria-hidden="true" className="shrink-0 text-icon-muted/70">
                /
              </li>
            ) : null}
            {threadTitle ? (
              <li className="flex min-w-0 items-center gap-2 font-medium text-foreground">
                {activeAgent ? <AgentIcon agent={activeAgent} /> : null}
                <span className="truncate tracking-[-0.015em]">{threadTitle}</span>
              </li>
            ) : (
              <li className="truncate font-medium text-foreground">{copy.appTitle}</li>
            )}
          </ol>
        </nav>
      </div>

      {/* Right: Branch badge + Liquid Glass Capsule Action Group */}
      <div className="flex shrink-0 items-center gap-2">
        {branchLabel ? (
          <Badge variant="outline" className="q-capsule hidden max-w-[150px] px-2.5 font-mono sm:inline-flex">
            <GitBranchIcon className="size-3 shrink-0 opacity-75" />
            <span className="truncate">{branchLabel}</span>
          </Badge>
        ) : null}

        {place ? (
          <div className="q-capsule-group flex items-center gap-0.5 p-0.5 md:hidden">
            {(place?.kind==="session" || notes.length>0) && (
              <Button
                variant="ghost-muted"
                size="icon-sm-pill"
                aria-label={copy.zh ? "评论和收藏" : "Review notes"}
                aria-expanded={review}
                onClick={()=>setReview(!review)}
              >
                <MessagesSquare className="size-4" />
              </Button>
            )}
            {place.kind === "session" && checkpoints.length > 0 ? (
              <Button
                variant="ghost-muted"
                size="sm-pill"
                onClick={() => {
                  setDiffTab("checkpoints");
                  setDiffPanelOpen(true);
                }}
                className="hidden h-6.5 px-2.5 sm:inline-flex"
              >
                <HistoryIcon className="size-3.5" />
                <span className="tabular-nums">{checkpoints.length}</span>
              </Button>
            ) : null}

            {canHandoff ? (
              <Button
                variant="ghost-muted"
                size="sm-pill"
                title={copy.handoff.title}
                onClick={() => setHandoffOpen(true)}
                className="hidden h-6.5 px-2.5 sm:inline-flex"
              >
                <ArrowRightLeftIcon className="size-3.5" />
                <span className="hidden lg:inline">{copy.zh ? "接力" : "Handoff"}</span>
              </Button>
            ) : null}

            <Button
              variant="ghost-muted"
              size="icon-sm-pill"
              title={copy.find.open}
              aria-label={copy.find.open}
              onClick={() => setThreadFindOpen(true)}
              className="hidden size-6.5 sm:inline-flex"
            >
              <SearchIcon className="size-3.5" />
            </Button>

            <Button
              variant={diffPanelOpen ? "default" : "ghost-muted"}
              size="sm-pill"
              onClick={() => {
                setDiffTab("changes");
                setDiffPanelOpen(!diffPanelOpen);
              }}
              className="h-6.5 px-2.5"
            >
              <GitCompareArrowsIcon className="size-3.5" />
              {changedCount > 0 ? (
                <span className="inline-flex items-center gap-1 font-mono text-[11px] tabular-nums">
                  {totalAdded > 0 ? (
                    <span className={cn(!diffPanelOpen && "text-diff-addition-foreground")}>+{totalAdded}</span>
                  ) : null}
                  {totalDeleted > 0 ? (
                    <span className={cn(!diffPanelOpen && "text-diff-deletion-foreground")}>-{totalDeleted}</span>
                  ) : null}
                  {totalAdded === 0 && totalDeleted === 0 ? <span>{changedCount}</span> : null}
                </span>
              ) : (
                <span className="hidden sm:inline">{copy.zh ? "变更" : "Diff"}</span>
              )}
            </Button>
          </div>
        ) : null}

        <Button
          variant="ghost"
          size="icon-sm-pill"
          title={copy.searchShort}
          aria-label={copy.searchShort}
          onClick={() => setCommandPaletteOpen(true)}
          className="q-capsule sm:hidden"
        >
          <SearchIcon className="size-4" />
        </Button>

        <MobileHeaderMenu canHandoff={canHandoff} />
      </div>
    </header>
    {review && (place?.kind==="session" || notes.length>0) && (
      <section className="shrink-0 px-2 text-sm md:hidden" aria-label={copy.zh ? "评论和收藏" : "Review notes"}>
        <CommentIndex zh={copy.zh} />
      </section>
    )}
    </>
  );
}
