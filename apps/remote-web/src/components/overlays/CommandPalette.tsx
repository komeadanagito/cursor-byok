//! T3 Code ⌘K Liquid Glass Command Palette for threads, projects, and quick workspace actions.
import {
  ArrowRightLeftIcon,
  FolderIcon,
  FolderPlusIcon,
  GitCompareArrowsIcon,
  MoonIcon,
  SearchIcon,
  SettingsIcon,
  SquarePenIcon,
  SunIcon,
} from "lucide-react";
import { useEffect, useMemo, useState } from "react";

import { AgentIcon } from "~/components/brand/AgentIcon";
import { Dialog, DialogPopup } from "~/components/ui/dialog";
import { Kbd } from "~/components/ui/primitives";
import { getCopy } from "~/lib/i18n";
import { cn, formatRelativeTime, workspaceTitle } from "~/lib/utils";
import { useRemoteStore } from "~/transport/store";

interface PaletteItem {
  id: string;
  section: string;
  label: string;
  detail?: string;
  icon: React.ReactNode;
  run: () => void;
}

export function CommandPalette() {
  const open = useRemoteStore((s) => s.commandPaletteOpen);
  const setOpen = useRemoteStore((s) => s.setCommandPaletteOpen);
  const overview = useRemoteStore((s) => s.overview);
  const place = useRemoteStore((s) => s.place);
  const locale = useRemoteStore((s) => s.locale);
  const resolvedTheme = useRemoteStore((s) => s.resolvedTheme);

  const selectSession = useRemoteStore((s) => s.selectSession);
  const startDraft = useRemoteStore((s) => s.startDraft);
  const setAddProjectOpen = useRemoteStore((s) => s.setAddProjectOpen);
  const setSettingsOpen = useRemoteStore((s) => s.setSettingsOpen);
  const setDiffPanelOpen = useRemoteStore((s) => s.setDiffPanelOpen);
  const setHandoffOpen = useRemoteStore((s) => s.setHandoffOpen);
  const setTheme = useRemoteStore((s) => s.setTheme);

  const copy = getCopy(locale);
  const [query, setQuery] = useState("");
  const [selectedIdx, setSelectedIdx] = useState(0);

  useEffect(() => {
    if (open) {
      setQuery("");
      setSelectedIdx(0);
    }
  }, [open]);

  const items = useMemo<PaletteItem[]>(() => {
    const out: PaletteItem[] = [];
    const workspaces = overview?.workspaces ?? [];
    const defaultWs = workspaces[0]?.id;

    // Quick Actions
    if (defaultWs) {
      out.push({
        id: "action:new-thread",
        section: copy.zh ? "快捷操作" : "Actions",
        label: copy.newThread,
        detail: workspaceTitle(workspaces[0]),
        icon: <SquarePenIcon className="size-4 text-muted-foreground" />,
        run: () => startDraft(defaultWs),
      });
    }
    out.push({
      id: "action:add-project",
      section: copy.zh ? "快捷操作" : "Actions",
      label: copy.addProject,
      icon: <FolderPlusIcon className="size-4 text-muted-foreground" />,
      run: () => setAddProjectOpen(true),
    });
    if (place) {
      out.push({
        id: "action:diff",
        section: copy.zh ? "快捷操作" : "Actions",
        label: copy.diff.title,
        icon: <GitCompareArrowsIcon className="size-4 text-muted-foreground" />,
        run: () => setDiffPanelOpen(true),
      });
    }
    if (place?.kind === "session") {
      out.push({
        id: "action:handoff",
        section: copy.zh ? "快捷操作" : "Actions",
        label: copy.handoff.title,
        icon: <ArrowRightLeftIcon className="size-4 text-muted-foreground" />,
        run: () => setHandoffOpen(true),
      });
    }
    out.push({
      id: "action:theme",
      section: copy.zh ? "快捷操作" : "Actions",
      label:
        resolvedTheme === "dark"
          ? copy.zh
            ? "切换至静谧浅色"
            : "Switch to Light Mode"
          : copy.zh
            ? "切换至纯碳深色"
            : "Switch to Dark Mode",
      icon:
        resolvedTheme === "dark" ? (
          <SunIcon className="size-4 text-muted-foreground" />
        ) : (
          <MoonIcon className="size-4 text-muted-foreground" />
        ),
      run: () => setTheme(resolvedTheme === "dark" ? "light" : "dark"),
    });
    out.push({
      id: "action:settings",
      section: copy.zh ? "快捷操作" : "Actions",
      label: copy.settings,
      icon: <SettingsIcon className="size-4 text-muted-foreground" />,
      run: () => setSettingsOpen(true),
    });

    // Threads
    for (const ws of workspaces) {
      const wsName = workspaceTitle(ws);
      for (const chat of ws.chats) {
        out.push({
          id: `thread:${chat.id}`,
          section: copy.zh ? "对话线程" : "Threads",
          label: chat.label?.trim() || copy.untitled,
          detail: [wsName, formatRelativeTime(chat.updatedAt, copy.zh)].filter(Boolean).join(" · "),
          icon: <AgentIcon agent={chat.agent ?? "cursor"} />,
          run: () => selectSession(chat.id),
        });
      }
    }

    // Projects
    for (const ws of workspaces) {
      out.push({
        id: `project:${ws.id}`,
        section: copy.projects,
        label: workspaceTitle(ws),
        detail: ws.id,
        icon: <FolderIcon className="size-4 text-muted-foreground" />,
        run: () => startDraft(ws.id),
      });
    }

    const q = query.trim().toLowerCase();
    if (!q) return out;
    return out.filter(
      (item) =>
        item.label.toLowerCase().includes(q) ||
        (item.detail?.toLowerCase().includes(q) ?? false) ||
        item.section.toLowerCase().includes(q),
    );
  }, [
    overview,
    place,
    copy,
    query,
    resolvedTheme,
    selectSession,
    startDraft,
    setAddProjectOpen,
    setDiffPanelOpen,
    setHandoffOpen,
    setSettingsOpen,
    setTheme,
  ]);

  const clampedIdx = Math.min(selectedIdx, Math.max(0, items.length - 1));

  const execute = (item: PaletteItem | undefined) => {
    if (!item) return;
    setOpen(false);
    item.run();
  };

  const handleKeyDown = (e: React.KeyboardEvent) => {
    if (e.key === "ArrowDown") {
      e.preventDefault();
      setSelectedIdx((i) => (items.length ? (i + 1) % items.length : 0));
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      setSelectedIdx((i) => (items.length ? (i - 1 + items.length) % items.length : 0));
    } else if (e.key === "Enter") {
      e.preventDefault();
      execute(items[clampedIdx]);
    }
  };

  let lastSection = "";

  return (
    <Dialog open={open} onOpenChange={setOpen}>
      <DialogPopup size="md" className="p-0" onKeyDown={handleKeyDown}>
        <div className="flex items-center gap-2.5 border-b border-border/75 px-4 py-3">
          <SearchIcon className="size-4 shrink-0 text-muted-foreground" />
          <input
            autoFocus
            value={query}
            onChange={(e) => {
              setQuery(e.target.value);
              setSelectedIdx(0);
            }}
            placeholder={copy.searchPlaceholder}
            className="w-full bg-transparent text-sm text-foreground placeholder:text-muted-foreground/75 outline-none"
          />
          <Kbd>ESC</Kbd>
        </div>

        <div className="max-h-[min(56dvh,420px)] overflow-y-auto p-2">
          {items.length === 0 ? (
            <div className="py-10 text-center text-xs text-muted-foreground">
              {copy.composer.noOptions}
            </div>
          ) : (
            items.map((item, idx) => {
              const showHeading = item.section !== lastSection;
              lastSection = item.section;
              const active = idx === clampedIdx;
              return (
                <div key={item.id}>
                  {showHeading ? (
                    <div className="px-2.5 pt-2.5 pb-1 text-[11px] font-medium text-muted-foreground first:pt-1">
                      {item.section}
                    </div>
                  ) : null}
                  <button
                    type="button"
                    onMouseEnter={() => setSelectedIdx(idx)}
                    onClick={() => execute(item)}
                    className={cn(
                      "flex w-full cursor-pointer items-center gap-2.5 rounded-[12px] px-2.5 py-2 text-left text-sm transition-colors",
                      active ? "bg-accent text-foreground" : "text-foreground/85 hover:bg-accent/60",
                    )}
                  >
                    <span className="flex size-5 shrink-0 items-center justify-center">
                      {item.icon}
                    </span>
                    <span className="min-w-0 flex-1 truncate font-medium">{item.label}</span>
                    {item.detail ? (
                      <span className="max-w-[44%] shrink-0 truncate text-xs text-muted-foreground tabular-nums">
                        {item.detail}
                      </span>
                    ) : null}
                  </button>
                </div>
              );
            })
          )}
        </div>
      </DialogPopup>
    </Dialog>
  );
}
