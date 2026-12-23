//! Opens workspace tools, project files and web addresses from one palette.
import { File, GitPullRequest, Globe, MessageCircle, Plus, Search, SquareTerminal, Diff } from "lucide-react";
import { useState } from "react";
import { Popover, PopoverTrigger, PopoverPopup } from "~/components/ui/popover";
import { browserAddress } from "./browser";

export type Tool = "files" | "changes" | "browser" | "side" | "terminal";
export const icons = {
  files: File,
  changes: Diff,
  browser: Globe,
  side: MessageCircle,
  terminal: SquareTerminal,
};
export function OpenTool({
  zh,
  desktop,
  labels,
  tabs,
  choose,
}: {
  zh: boolean;
  desktop: boolean;
  tabs: string[];
  labels: Record<Tool, string>;
  choose: (tool: Tool, value?: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const run = (tool: Tool, value?: string) => {
    setOpen(false);
    choose(tool, value);
  };
  const url =
    desktop && /^(https?:\/\/|localhost[:/]|127\.0\.0\.1|www\.)/i.test(query.trim()) && browserAddress(query);
  const row =
    "flex w-full cursor-pointer items-center gap-2 rounded-md px-2 py-1.5 text-left hover:bg-secondary focus:bg-secondary";
  return (
    <Popover
      open={open}
      onOpenChange={(v) => {
        setOpen(v);
        if (v) setQuery("");
      }}
    >
      <PopoverTrigger
        aria-label={zh ? "打开工具" : "Open tool"}
        className="cursor-pointer rounded-md p-1.5 hover:bg-secondary aria-expanded:bg-secondary"
      >
        <Plus size={16} />
      </PopoverTrigger>
      <PopoverPopup
        className="w-72 overflow-auto rounded-xl border bg-card text-[13px] shadow-lg"
        align="start"
      >
        <label className="mb-1 flex items-center gap-2 border-b px-2 py-2 text-muted-foreground">
          <Search size={15} />
          <input
            autoFocus
            className="min-w-0 flex-1 text-foreground outline-none"
            placeholder={zh ? "打开文件、URL 等" : "Open file, URL…"}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.nativeEvent.isComposing)
                url ? run("browser", url) : run("files", query);
            }}
          />
        </label>
        {url && (
          <button className={row} onClick={() => run("browser", url)}>
            <Globe size={15} />
            <span className="truncate">{url}</span>
          </button>
        )}
        {(["files", "changes", "terminal", "browser", "side"] as Tool[]).map((tool) => {
          if (!desktop && ["terminal", "side", "browser"].includes(tool)) return null;
          const Icon = icons[tool];
          return (
            <button
              key={tool}
              className={row}
              onClick={() => run(tool, tool === "files" ? query : undefined)}
            >
              <Icon size={15} />
              {labels[tool]}
              {(tabs.includes(tool) || (tool === "files" && tabs.some((id) => id.startsWith("file:")))) && (
                <span className="ml-auto text-xs text-muted-foreground">
                  {zh ? "已打开" : "Already open"}
                </span>
              )}
            </button>
          );
        })}
        {desktop && (
          <button className={row} onClick={() => run("browser", url || "https://github.com/pulls")}>
            <GitPullRequest size={15} />
            {zh ? "拉取请求" : "Pull requests"}
          </button>
        )}
      </PopoverPopup>
    </Popover>
  );
}
