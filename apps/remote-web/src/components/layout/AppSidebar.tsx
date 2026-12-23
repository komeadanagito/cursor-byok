//! T3 Code collapsible left sidebar with project shelf headers, thread rows, and QueryOne footer.
import {
  ArrowLeftIcon,
  ChevronRightIcon,
  FolderGit2Icon,
  FolderIcon,
  FolderPlusIcon,
  GitBranchIcon,
  MoonIcon,
  PanelLeftCloseIcon,
  PinIcon,
  PlusIcon,
  SearchIcon,
  SettingsIcon,
  SquarePenIcon,
  SunIcon,
  SunMoonIcon,
} from "lucide-react";
import { useEffect, useMemo, useState } from "react";

import { AgentIcon } from "~/components/brand/AgentIcon";
import { QueryOneWordmark } from "~/components/brand/QueryOneWordmark";
import { Badge } from "~/components/ui/badge";
import { Button } from "~/components/ui/button";
import { Kbd, Sheet, Spinner } from "~/components/ui/primitives";
import { getCopy } from "~/lib/i18n";
import type { ChatSummary, WorkspaceSummary } from "~/lib/protocol";
import { cn, formatRelativeTime, isMacPlatform, workspaceTitle } from "~/lib/utils";
import { isDesktopEmbed, isRelayMount, pickDesktopProjectFolder } from "~/transport/link";
import { useMobileStore } from "~/transport/mobileStore";
import { useRemoteStore, type GroupBy } from "~/transport/store";

interface FlatThread {
  chat: ChatSummary;
  workspace: WorkspaceSummary;
}

function threadStatusPriority(state?: string): number {
  if (state === "waiting") return 0;
  if (state === "running") return 1;
  return 2;
}

function hiddenDotColor(chats: ChatSummary[]): string | null {
  if (chats.some((c) => c.state === "waiting")) return "bg-warning";
  if (chats.some((c) => c.state === "running")) return "bg-info";
  return null;
}

function ThreadStatusDot({ state }: { state?: string }) {
  if (state === "running") {
    return <Spinner className="size-3 text-info" />;
  }
  if (state === "waiting") {
    return (
      <span className="relative flex size-2 shrink-0">
        <span className="absolute inline-flex size-full animate-ping rounded-full bg-warning/75" />
        <span className="relative inline-flex size-2 rounded-full bg-warning" />
      </span>
    );
  }
  return null;
}

function SidebarThreadRow({
  chat,
  workspace,
  active,
  pinned,
  showProject,
  zh,
  onSelect,
  onTogglePin,
}: {
  chat: ChatSummary;
  workspace: WorkspaceSummary;
  active: boolean;
  pinned: boolean;
  showProject?: boolean;
  zh: boolean;
  onSelect: () => void;
  onTogglePin: () => void;
}) {
  const copy = getCopy(zh ? "zh" : "en");
  const timeLabel = formatRelativeTime(chat.updatedAt, zh);

  return (
    <div
      className={cn(
        "group/thread relative flex items-center rounded-[10px] transition-colors duration-100",
        active
          ? "bg-sidebar-row-selected text-sidebar-foreground shadow-[0_1px_2px_rgba(0,0,0,0.05)] ring-1 ring-border/80 dark:shadow-none dark:ring-white/10"
          : "text-sidebar-foreground/85 hover:bg-sidebar-row-hover hover:text-sidebar-foreground",
      )}
    >
      <button
        type="button"
        onClick={onSelect}
        className="flex min-w-0 flex-1 cursor-pointer items-center gap-2 px-2.5 py-1.5 text-left outline-none"
      >
        <div className="flex size-4 shrink-0 items-center justify-center">
          {chat.state === "running" || chat.state === "waiting" ? (
            <ThreadStatusDot state={chat.state} />
          ) : (
            <AgentIcon agent={chat.agent ?? "cursor"} className="size-4" />
          )}
        </div>
        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-1.5">
            <span
              className={cn(
                "min-w-0 flex-1 truncate text-[13px] leading-snug",
                active ? "font-medium text-foreground" : "font-normal",
              )}
            >
              {chat.label?.trim() || copy.untitled}
            </span>
            {timeLabel ? (
              <span className="shrink-0 text-[11px] tabular-nums text-sidebar-muted-foreground/80 group-hover/thread:opacity-0">
                {timeLabel}
              </span>
            ) : null}
          </div>
          {showProject || chat.branch ? (
            <div className="mt-0.5 flex items-center gap-1.5 text-[11px] text-sidebar-muted-foreground">
              {showProject ? <span className="truncate">{workspaceTitle(workspace)}</span> : null}
              {chat.branch ? (
                <span className="inline-flex min-w-0 items-center gap-0.5 truncate font-mono text-[10px] opacity-85">
                  <GitBranchIcon className="size-2.5 shrink-0" />
                  <span className="truncate">{chat.branch}</span>
                </span>
              ) : null}
            </div>
          ) : null}
        </div>
      </button>

      <button
        type="button"
        title={pinned ? copy.unpin : copy.pin}
        aria-label={pinned ? copy.unpin : copy.pin}
        onClick={(e) => {
          e.stopPropagation();
          onTogglePin();
        }}
        className={cn(
          "absolute right-1.5 flex size-6 cursor-pointer items-center justify-center rounded-md text-sidebar-muted-foreground opacity-0 transition-opacity hover:bg-accent hover:text-foreground group-hover/thread:opacity-100 focus-visible:opacity-100",
          pinned && "opacity-75 text-foreground",
        )}
      >
        <PinIcon className={cn("size-3", pinned && "fill-current")} />
      </button>
    </div>
  );
}

function SidebarContent({ onCollapse }: { onCollapse?: () => void }) {
  const overview = useRemoteStore((s) => s.overview);
  const online = useRemoteStore((s) => s.online);
  const slow = useRemoteStore((s) => s.slow);
  const computerName = useRemoteStore((s) => s.computerName);
  const place = useRemoteStore((s) => s.place);
  const locale = useRemoteStore((s) => s.locale);
  const theme = useRemoteStore((s) => s.theme);
  const groupBy = useRemoteStore((s) => s.groupBy);
  const pinnedIds = useRemoteStore((s) => s.pinnedIds);
  const collapsedFolders = useRemoteStore((s) => s.collapsedFolders);

  const selectSession = useRemoteStore((s) => s.selectSession);
  const startDraft = useRemoteStore((s) => s.startDraft);
  const togglePin = useRemoteStore((s) => s.togglePin);
  const toggleFolder = useRemoteStore((s) => s.toggleFolder);
  const setGroupBy = useRemoteStore((s) => s.setGroupBy);
  const setCommandPaletteOpen = useRemoteStore((s) => s.setCommandPaletteOpen);
  const addProject = useRemoteStore((s) => s.addProject);
  const setAddProjectOpen = useRemoteStore((s) => s.setAddProjectOpen);
  const setSettingsOpen = useRemoteStore((s) => s.setSettingsOpen);
  const setTheme = useRemoteStore((s) => s.setTheme);
  const disconnect = useRemoteStore((s) => s.disconnect);
  const mobileMode = useMobileStore((s) => s.mobileMode);
  const leaveWorkspace = useMobileStore((s) => s.leaveWorkspace);

  const copy = getCopy(locale);
  const workspaces = overview?.workspaces ?? [];
  const activeSessionId = place?.kind === "session" ? place.session : null;
  const activeDraftWorkspace = place?.kind === "draft" ? place.workspace : null;
  const desktopEmbed = isDesktopEmbed();
  const [initial, setInitial] = useState("");
  useEffect(() => {
    if (!desktopEmbed) return;
    const controller = new AbortController();
    void fetch("/__byok-api__/api/remote", { signal: controller.signal })
      .then((response) => response.json())
      .then(({ web_tunnel }) => {
        if (web_tunnel?.bound) setInitial(web_tunnel.email.trim().charAt(0).toUpperCase());
      }).catch(() => setInitial(""));
    return () => controller.abort();
  }, [desktopEmbed]);
  const relayMounted = isRelayMount();
  const isMac = isMacPlatform();

  const triggerAddProject = () => {
    if (!pickDesktopProjectFolder((path) => void addProject(path))) {
      setAddProjectOpen(true);
    }
  };

  const allThreads = useMemo<FlatThread[]>(() => {
    const out: FlatThread[] = [];
    for (const workspace of workspaces) {
      for (const chat of workspace.chats) {
        out.push({ chat, workspace });
      }
    }
    return out;
  }, [workspaces]);

  const pinnedThreads = useMemo(
    () =>
      pinnedIds
        .map((id) => allThreads.find((t) => t.chat.id === id))
        .filter((t): t is FlatThread => Boolean(t)),
    [allThreads, pinnedIds],
  );

  const sortedByRecent = useMemo(
    () =>
      [...allThreads].sort(
        (a, b) => (b.chat.updatedAt ?? 0) - (a.chat.updatedAt ?? 0),
      ),
    [allThreads],
  );

  const groupedByStatus = useMemo(() => {
    const buckets: { key: string; label: string; items: FlatThread[] }[] = [
      { key: "waiting", label: copy.status.waiting, items: [] },
      { key: "running", label: copy.status.running, items: [] },
      { key: "idle", label: copy.status.idle, items: [] },
    ];
    for (const item of sortedByRecent) {
      const idx = threadStatusPriority(item.chat.state);
      buckets[idx].items.push(item);
    }
    return buckets.filter((b) => b.items.length > 0);
  }, [sortedByRecent, copy.status]);

  const cycleTheme = (e: React.MouseEvent<HTMLButtonElement>) => {
    const next = theme === "auto" ? "light" : theme === "light" ? "dark" : "auto";
    const rect = e.currentTarget.getBoundingClientRect();
    setTheme(next, { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 });
  };

  const ThemeIcon = theme === "light" ? SunIcon : theme === "dark" ? MoonIcon : SunMoonIcon;
  const defaultWorkspaceId = workspaces[0]?.id;

  return (
    <div className="flex h-full flex-col bg-sidebar text-sidebar-foreground select-none">
      {/* T3 Code 52px Sidebar Chrome Header */}
      <div
        className={cn(
          "flex h-[var(--workspace-topbar-height)] shrink-0 items-center justify-between gap-2 px-3",
          desktopEmbed && "md:pl-[132px]",
        )}
      >
        <div className="flex min-w-0 items-center gap-2">
          {!desktopEmbed ? <QueryOneWordmark suffix="remote" /> : null}
        </div>
        <div className="flex items-center gap-1">
          {defaultWorkspaceId ? (
            <Button
              variant="ghost-muted"
              size="icon-sm"
              title={copy.newThread}
              aria-label={copy.newThread}
              onClick={() => startDraft(defaultWorkspaceId)}
            >
              <SquarePenIcon className="size-4" />
            </Button>
          ) : null}
          {onCollapse ? (
            <Button
              variant="ghost-muted"
              size="icon-sm"
              title={copy.toggleSidebar}
              aria-label={copy.toggleSidebar}
              onClick={onCollapse}
            >
              <PanelLeftCloseIcon className="size-4" />
            </Button>
          ) : null}
        </div>
      </div>

      {/* T3 Code Search Trigger + View Controls (QueryOne Capsules) */}
      <div className="flex shrink-0 flex-col gap-2 px-2.5 pb-2">
        <button
          type="button"
          onClick={() => setCommandPaletteOpen(true)}
          className="q-capsule flex h-8 w-full cursor-pointer items-center gap-2 px-3 text-xs text-sidebar-muted-foreground hover:text-foreground"
        >
          <SearchIcon className="size-3.5 shrink-0 opacity-75" />
          <span className="flex-1 truncate text-left">{copy.searchShort}…</span>
          <Kbd className="h-4.5 rounded-full border-border/80 bg-background/80 px-1.5 text-[10px]">
            {isMac ? "⌘K" : "Ctrl K"}
          </Kbd>
        </button>

        {/* Segmented Grouping Capsule + Add Project Capsule */}
        <div className="flex items-center justify-between gap-1.5">
          <div className="q-capsule-group inline-flex flex-1 p-0.5">
            {(["project", "status", "date"] as GroupBy[]).map((mode) => (
              <button
                key={mode}
                type="button"
                onClick={() => setGroupBy(mode)}
                className={cn(
                  "flex-1 cursor-pointer rounded-full px-2 py-1 text-[11px] font-medium transition-all duration-150",
                  groupBy === mode
                    ? "bg-card text-foreground shadow-xs ring-1 ring-black/6 dark:bg-white/14 dark:text-foreground dark:shadow-none dark:ring-white/12"
                    : "text-sidebar-muted-foreground hover:text-foreground",
                )}
              >
                {copy.groupBy[mode]}
              </button>
            ))}
          </div>
          <Button
            variant="ghost"
            size="icon-sm-pill"
            title={copy.addProject}
            aria-label={copy.addProject}
            onClick={triggerAddProject}
            className="q-capsule size-7 text-sidebar-muted-foreground hover:text-foreground"
          >
            <FolderPlusIcon className="size-3.5" />
          </Button>
        </div>
      </div>

      {/* Scrollable Workspace & Thread Tree */}
      <div className="min-h-0 flex-1 overflow-y-auto px-2 pb-3">
        {/* Pinned Section */}
        {pinnedThreads.length > 0 ? (
          <div className="mb-3">
            <div className="flex items-center gap-1.5 px-2.5 py-1 text-[11px] font-medium text-sidebar-muted-foreground">
              <PinIcon className="size-3 opacity-70" />
              <span>{copy.pinned}</span>
            </div>
            <div className="mt-0.5 space-y-0.5">
              {pinnedThreads.map(({ chat, workspace }) => (
                <SidebarThreadRow
                  key={`pin:${chat.id}`}
                  chat={chat}
                  workspace={workspace}
                  active={activeSessionId === chat.id}
                  pinned
                  showProject
                  zh={copy.zh}
                  onSelect={() => selectSession(chat.id)}
                  onTogglePin={() => togglePin(chat.id)}
                />
              ))}
            </div>
          </div>
        ) : null}

        {/* Mode 1: By Project (T3 Code Folder Shelf Headers) */}
        {groupBy === "project" ? (
          <ul className="space-y-2">
            {workspaces.map((ws) => {
              const collapsed = collapsedFolders.includes(ws.id);
              const dot = collapsed ? hiddenDotColor(ws.chats) : null;
              const isDraftHere = activeDraftWorkspace === ws.id;

              return (
                <li key={ws.id} className="group/project-folder list-none">
                  <div className="relative flex items-center">
                    <button
                      type="button"
                      aria-expanded={!collapsed}
                      onClick={() => toggleFolder(ws.id)}
                      className="flex h-8 w-full cursor-pointer items-center gap-2 rounded-[10px] px-2 text-left transition-colors hover:bg-sidebar-row-hover outline-none"
                    >
                      <ChevronRightIcon
                        className={cn(
                          "size-3.5 shrink-0 text-sidebar-muted-foreground/75 transition-transform duration-150",
                          !collapsed && "rotate-90",
                        )}
                      />
                      {ws.host ? (
                        <FolderGit2Icon className="size-3.5 shrink-0 text-sidebar-muted-foreground" />
                      ) : (
                        <FolderIcon className="size-3.5 shrink-0 text-sidebar-muted-foreground" />
                      )}
                      <span className="min-w-0 flex-1 truncate text-[13px] font-medium text-sidebar-foreground/92">
                        {workspaceTitle(ws)}
                      </span>
                      {dot ? <span className={cn("size-1.5 shrink-0 rounded-full", dot)} /> : null}
                      {collapsed && ws.chats.length > 0 ? (
                        <Badge size="sm" variant="secondary" className="mr-5">
                          {ws.chats.length}
                        </Badge>
                      ) : null}
                    </button>

                    <button
                      type="button"
                      title={copy.newThreadInProject}
                      aria-label={copy.newThreadInProject}
                      onClick={(e) => {
                        e.stopPropagation();
                        startDraft(ws.id);
                      }}
                      className="absolute right-1.5 flex size-6 cursor-pointer items-center justify-center rounded-md text-sidebar-muted-foreground opacity-0 transition-opacity hover:bg-accent hover:text-foreground group-hover/project-folder:opacity-100 focus-visible:opacity-100"
                    >
                      <PlusIcon className="size-3.5" />
                    </button>
                  </div>

                  {!collapsed ? (
                    <div className="mt-0.5 ml-[15px] space-y-0.5 border-l border-sidebar-border/80 pl-2">
                      {isDraftHere ? (
                        <div className="flex items-center gap-2 rounded-[10px] bg-sidebar-row-selected px-2.5 py-1.5 text-[13px] font-medium text-foreground ring-1 ring-border/80">
                          <SquarePenIcon className="size-3.5 shrink-0 text-muted-foreground" />
                          <span className="truncate">{copy.newThread}</span>
                        </div>
                      ) : null}
                      {ws.chats.length === 0 && !isDraftHere ? (
                        <button
                          type="button"
                          onClick={() => startDraft(ws.id)}
                          className="flex w-full cursor-pointer items-center gap-1.5 rounded-[9px] px-2.5 py-1.5 text-xs text-sidebar-muted-foreground/75 transition-colors hover:bg-sidebar-row-hover hover:text-foreground"
                        >
                          <PlusIcon className="size-3" />
                          <span>{copy.noThreadsInProject}</span>
                        </button>
                      ) : (
                        ws.chats.map((chat) => (
                          <SidebarThreadRow
                            key={chat.id}
                            chat={chat}
                            workspace={ws}
                            active={activeSessionId === chat.id}
                            pinned={pinnedIds.includes(chat.id)}
                            zh={copy.zh}
                            onSelect={() => selectSession(chat.id)}
                            onTogglePin={() => togglePin(chat.id)}
                          />
                        ))
                      )}
                    </div>
                  ) : null}
                </li>
              );
            })}
          </ul>
        ) : null}

        {/* Mode 2: By Status */}
        {groupBy === "status" ? (
          <div className="space-y-3">
            {groupedByStatus.map((bucket) => (
              <div key={bucket.key}>
                <div className="flex items-center justify-between px-2.5 py-1 text-[11px] font-medium text-sidebar-muted-foreground">
                  <span>{bucket.label}</span>
                  <span className="tabular-nums opacity-70">{bucket.items.length}</span>
                </div>
                <div className="mt-0.5 space-y-0.5">
                  {bucket.items.map(({ chat, workspace }) => (
                    <SidebarThreadRow
                      key={chat.id}
                      chat={chat}
                      workspace={workspace}
                      active={activeSessionId === chat.id}
                      pinned={pinnedIds.includes(chat.id)}
                      showProject
                      zh={copy.zh}
                      onSelect={() => selectSession(chat.id)}
                      onTogglePin={() => togglePin(chat.id)}
                    />
                  ))}
                </div>
              </div>
            ))}
          </div>
        ) : null}

        {/* Mode 3: By Recent Date */}
        {groupBy === "date" ? (
          <div className="space-y-0.5">
            {sortedByRecent.map(({ chat, workspace }) => (
              <SidebarThreadRow
                key={chat.id}
                chat={chat}
                workspace={workspace}
                active={activeSessionId === chat.id}
                pinned={pinnedIds.includes(chat.id)}
                showProject
                zh={copy.zh}
                onSelect={() => selectSession(chat.id)}
                onTogglePin={() => togglePin(chat.id)}
              />
            ))}
          </div>
        ) : null}
      </div>

      {/* Quiet Sidebar Footer */}
      <div className="shrink-0 border-t border-sidebar-border/80 px-2.5 py-2 pb-[max(0.5rem,env(safe-area-inset-bottom))]">
        {mobileMode ? (
          <button
            type="button"
            onClick={() => leaveWorkspace(disconnect)}
            className="mb-1.5 flex w-full cursor-pointer items-center gap-1.5 rounded-[10px] px-2 py-1 text-left text-xs font-medium text-sidebar-muted-foreground transition-colors hover:bg-sidebar-row-hover hover:text-foreground"
          >
            <ArrowLeftIcon className="size-3.5" />
            <span>{copy.allMachines}</span>
          </button>
        ) : relayMounted ? (
          <a
            href="/"
            className="mb-1.5 flex items-center gap-1.5 rounded-[10px] px-2 py-1 text-xs font-medium text-sidebar-muted-foreground transition-colors hover:bg-sidebar-row-hover hover:text-foreground"
          >
            <ArrowLeftIcon className="size-3.5" />
            <span>{copy.allMachines}</span>
          </a>
        ) : null}

        <div className="flex items-center justify-between gap-2 px-1.5 py-1">
          <div className="flex min-w-0 items-center gap-2">
            <span className="relative grid size-8 shrink-0 place-items-center rounded-full bg-sky-500/15 text-sm font-semibold text-sky-700 dark:text-sky-300">
              {initial || "Q"}
              <span
              className={cn(
                "absolute -bottom-0.5 right-0 size-2.5 rounded-full ring-2 ring-sidebar",
                !online ? "bg-error" : slow ? "bg-warning" : "bg-success",
              )}
            />
            </span>
            <div className="min-w-0">
              <div className="truncate text-xs font-medium text-foreground">
                {computerName || copy.appTitle}
              </div>
              <div className="truncate text-[10px] text-sidebar-muted-foreground">
                {!online ? copy.status.offline : slow ? copy.status.slow : copy.status.online}
              </div>
            </div>
          </div>

          <div className="q-capsule-group flex shrink-0 items-center gap-0.5 p-0.5">
            <Button
              variant="ghost-muted"
              size="icon-sm-pill"
              title={copy.settingsDialog.appearance}
              aria-label={copy.settingsDialog.appearance}
              onClick={cycleTheme}
              className="size-6.5"
            >
              <ThemeIcon className="size-3.5" />
            </Button>
            <Button
              variant="ghost-muted"
              size="icon-sm-pill"
              title={copy.settings}
              aria-label={copy.settings}
              onClick={() => setSettingsOpen(true)}
              className="size-6.5"
            >
              <SettingsIcon className="size-3.5" />
            </Button>
          </div>
        </div>
      </div>
    </div>
  );
}

export function AppSidebar() {
  const sidebarOpen = useRemoteStore((s) => s.sidebarOpen);
  const mobileSidebarOpen = useRemoteStore((s) => s.mobileSidebarOpen);
  const setSidebarOpen = useRemoteStore((s) => s.setSidebarOpen);
  const setMobileSidebarOpen = useRemoteStore((s) => s.setMobileSidebarOpen);

  return (
    <>
      {/* Desktop collapsible quiet sidebar */}
      <aside
        aria-label="Workspace sidebar"
        className={cn(
          "hidden h-full shrink-0 border-r border-sidebar-border transition-[width] duration-200 ease-[var(--ease-spring)] md:block",
          sidebarOpen ? "w-[264px]" : "w-0 overflow-hidden border-r-0",
        )}
      >
        <div className="h-full w-[264px]">
          <SidebarContent onCollapse={() => setSidebarOpen(false)} />
        </div>
      </aside>

      {/* Mobile slide-over sheet */}
      <Sheet open={mobileSidebarOpen} onOpenChange={setMobileSidebarOpen} side="left">
        <SidebarContent onCollapse={() => setMobileSidebarOpen(false)} />
      </Sheet>
    </>
  );
}
