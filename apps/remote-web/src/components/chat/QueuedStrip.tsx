//! T3 Code QueuedRunsControl adapted to QueryOne Liquid Glass (edit, reorder, remove, resume).
import {
  ArrowDownIcon,
  ArrowUpIcon,
  CheckIcon,
  ImageIcon,
  LayersIcon,
  PencilIcon,
  PlayIcon,
  Trash2Icon,
  XIcon,
} from "lucide-react";
import { useState } from "react";

import { Button } from "~/components/ui/button";
import { Input } from "~/components/ui/primitives";
import { getCopy } from "~/lib/i18n";
import type { QueuedItem } from "~/lib/protocol";
import { useRemoteStore } from "~/transport/store";

const VISIBLE_LIMIT = 3;

export function QueuedStrip({
  items,
  paused,
  readOnly,
}: {
  items: QueuedItem[];
  paused?: boolean;
  readOnly?: boolean;
}) {
  const locale = useRemoteStore((s) => s.locale);
  const editQueued = useRemoteStore((s) => s.editQueued);
  const moveQueued = useRemoteStore((s) => s.moveQueued);
  const removeQueued = useRemoteStore((s) => s.removeQueued);
  const resumeQueue = useRemoteStore((s) => s.resumeQueue);

  const copy = getCopy(locale);
  const [showAll, setShowAll] = useState(false);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editText, setEditText] = useState("");
  const [busyId, setBusyId] = useState<string | null>(null);

  if (!items.length) return null;

  const visible = items.length > VISIBLE_LIMIT && !showAll ? items.slice(0, VISIBLE_LIMIT - 1) : items;
  const hiddenCount = items.length - visible.length;

  const saveEdit = async (id: string) => {
    const trimmed = editText.trim();
    if (!trimmed) return;
    setBusyId(id);
    const ok = await editQueued(id, trimmed);
    setBusyId(null);
    if (ok) setEditingId(null);
  };

  return (
    <div className="composer-glass q-fade-up mb-2 rounded-[16px] px-3.5 py-2.5">
      <div className="mb-1.5 flex items-center justify-between gap-2 text-xs">
        <div className="flex items-center gap-1.5 font-medium text-muted-foreground">
          <LayersIcon className="size-3.5" />
          <span className="tabular-nums">{copy.queue.heading(items.length)}</span>
          {paused ? (
            <span className="rounded-full bg-warning-surface px-2 py-0.5 text-[10px] font-medium text-warning-foreground">
              {copy.queue.paused}
            </span>
          ) : null}
        </div>
        {paused && !readOnly ? (
          <Button size="xs-pill" variant="secondary" onClick={() => void resumeQueue()}>
            <PlayIcon className="size-3" />
            <span>{copy.queue.resume}</span>
          </Button>
        ) : null}
      </div>

      <ol className="space-y-1">
        {visible.map((item, idx) => {
          const isEditing = editingId === item.id;
          const isBusy = busyId === item.id;
          const canMoveUp = idx > 0;
          const canMoveDown = idx < items.length - 1;

          return (
            <li
              key={item.id}
              className="group/q flex items-center gap-2 rounded-[10px] border border-border/60 bg-background/60 px-2.5 py-1.5 text-xs"
            >
              {isEditing ? (
                <div className="flex min-w-0 flex-1 items-center gap-1.5">
                  <Input
                    autoFocus
                    value={editText}
                    onChange={(e) => setEditText(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") {
                        e.preventDefault();
                        void saveEdit(item.id);
                      } else if (e.key === "Escape") {
                        setEditingId(null);
                      }
                    }}
                    className="h-7 flex-1 text-xs"
                  />
                  <Button
                    size="icon-xs"
                    disabled={isBusy || !editText.trim()}
                    title={copy.queue.save}
                    onClick={() => void saveEdit(item.id)}
                  >
                    <CheckIcon className="size-3" />
                  </Button>
                  <Button
                    size="icon-xs"
                    variant="ghost-muted"
                    title={copy.queue.cancel}
                    onClick={() => setEditingId(null)}
                  >
                    <XIcon className="size-3" />
                  </Button>
                </div>
              ) : (
                <>
                  <span className="min-w-0 flex-1 truncate text-foreground/90">
                    {item.text || (item.images ? copy.queue.imagesCount(item.images) : "")}
                  </span>
                  {item.images ? (
                    <span className="inline-flex shrink-0 items-center gap-1 rounded-full bg-secondary px-1.5 py-0.5 text-[10px] text-muted-foreground tabular-nums">
                      <ImageIcon className="size-2.5" />
                      {item.images}
                    </span>
                  ) : null}
                  {!readOnly ? (
                    <div className="flex shrink-0 items-center gap-0.5 opacity-75 transition-opacity group-hover/q:opacity-100">
                      <Button
                        size="icon-xs"
                        variant="ghost-muted"
                        disabled={isBusy}
                        title={copy.queue.edit}
                        onClick={() => {
                          setEditingId(item.id);
                          setEditText(item.text);
                        }}
                      >
                        <PencilIcon className="size-3" />
                      </Button>
                      {items.length > 1 ? (
                        <>
                          <Button
                            size="icon-xs"
                            variant="ghost-muted"
                            disabled={isBusy || !canMoveUp}
                            title={copy.queue.moveUp}
                            onClick={() => void moveQueued(item.id, items[idx - 1]?.id ?? null)}
                          >
                            <ArrowUpIcon className="size-3" />
                          </Button>
                          <Button
                            size="icon-xs"
                            variant="ghost-muted"
                            disabled={isBusy || !canMoveDown}
                            title={copy.queue.moveDown}
                            onClick={() => void moveQueued(item.id, items[idx + 2]?.id ?? null)}
                          >
                            <ArrowDownIcon className="size-3" />
                          </Button>
                        </>
                      ) : null}
                      <Button
                        size="icon-xs"
                        variant="ghost-destructive"
                        disabled={isBusy}
                        title={copy.queue.remove}
                        onClick={() => void removeQueued(item.id)}
                      >
                        <Trash2Icon className="size-3" />
                      </Button>
                    </div>
                  ) : null}
                </>
              )}
            </li>
          );
        })}
      </ol>

      {items.length > VISIBLE_LIMIT ? (
        <button
          type="button"
          onClick={() => setShowAll((v) => !v)}
          className="mt-1.5 cursor-pointer text-[11px] font-medium text-muted-foreground hover:text-foreground"
        >
          {showAll ? copy.queue.showLess : copy.queue.showMore(hiddenCount)}
        </button>
      ) : null}
    </div>
  );
}
