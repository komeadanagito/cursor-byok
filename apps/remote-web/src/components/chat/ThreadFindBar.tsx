//! T3 Code floating Liquid Glass in-thread Find bar (⌘F / Ctrl+F) with match navigation.
import { ChevronDownIcon, ChevronUpIcon, SearchIcon, XIcon } from "lucide-react";

import { Button } from "~/components/ui/button";
import { getCopy } from "~/lib/i18n";
import { useRemoteStore } from "~/transport/store";

export function ThreadFindBar({ totalMatches }: { totalMatches: number }) {
  const open = useRemoteStore((s) => s.threadFindOpen);
  const query = useRemoteStore((s) => s.threadFindQuery);
  const activeIdx = useRemoteStore((s) => s.threadFindIndex);
  const locale = useRemoteStore((s) => s.locale);

  const setOpen = useRemoteStore((s) => s.setThreadFindOpen);
  const setQuery = useRemoteStore((s) => s.setThreadFindQuery);
  const setIndex = useRemoteStore((s) => s.setThreadFindIndex);

  const copy = getCopy(locale);

  if (!open) return null;

  const step = (delta: 1 | -1) => {
    if (totalMatches <= 0) return;
    setIndex((activeIdx + delta + totalMatches) % totalMatches);
  };

  return (
    <div
      data-thread-find-bar=""
      className="dropdown-glass q-fade-up absolute top-3 right-4 z-30 flex w-[min(320px,calc(100%-2rem))] items-center gap-1.5 rounded-full px-3 py-1.5"
    >
      <SearchIcon className="size-3.5 shrink-0 text-muted-foreground" />
      <input
        autoFocus
        value={query}
        onChange={(e) => setQuery(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Escape") {
            e.preventDefault();
            setOpen(false);
          } else if (e.key === "Enter") {
            e.preventDefault();
            step(e.shiftKey ? -1 : 1);
          }
        }}
        placeholder={copy.find.placeholder}
        className="min-w-0 flex-1 bg-transparent text-xs text-foreground placeholder:text-muted-foreground/75 outline-none"
      />
      {query.trim() ? (
        <span className="shrink-0 font-mono text-[11px] text-muted-foreground tabular-nums">
          {totalMatches > 0 ? `${Math.min(activeIdx + 1, totalMatches)}/${totalMatches}` : copy.find.noMatches}
        </span>
      ) : null}
      <Button
        size="icon-xs"
        variant="ghost-muted"
        disabled={totalMatches <= 0}
        onClick={() => step(-1)}
        aria-label="Previous match"
      >
        <ChevronUpIcon className="size-3.5" />
      </Button>
      <Button
        size="icon-xs"
        variant="ghost-muted"
        disabled={totalMatches <= 0}
        onClick={() => step(1)}
        aria-label="Next match"
      >
        <ChevronDownIcon className="size-3.5" />
      </Button>
      <Button
        size="icon-xs"
        variant="ghost-muted"
        onClick={() => setOpen(false)}
        aria-label="Close find"
      >
        <XIcon className="size-3.5" />
      </Button>
    </div>
  );
}
