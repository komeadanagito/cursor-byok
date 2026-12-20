//! T3 Code Empty, Input, Kbd, Spinner, Skeleton, and Sheet primitives.
import { Dialog as DialogPrimitive } from "@base-ui/react/dialog";
import type * as React from "react";

import { cn } from "~/lib/utils";

export function Empty({
  className,
  size = "default",
  ...props
}: React.ComponentProps<"div"> & { size?: "default" | "hero" }) {
  return (
    <div
      data-slot="empty"
      className={cn(
        "flex min-w-0 flex-1 flex-col items-center justify-center p-6 text-center text-balance md:p-12",
        size === "hero" && "gap-5",
        className,
      )}
      {...props}
    />
  );
}

export function EmptyTitle({ className, ...props }: React.ComponentProps<"h1">) {
  return (
    <h1
      data-slot="empty-title"
      className={cn(
        "text-2xl font-semibold tracking-[-0.03em] text-foreground sm:text-3xl",
        className,
      )}
      {...props}
    />
  );
}

export function EmptyDescription({ className, ...props }: React.ComponentProps<"p">) {
  return (
    <p
      data-slot="empty-description"
      className={cn("mt-2 text-sm leading-relaxed text-muted-foreground", className)}
      {...props}
    />
  );
}

export function Input({ className, ...props }: React.ComponentProps<"input">) {
  return (
    <input
      className={cn(
        "h-9 w-full rounded-[12px] border border-border bg-muted/70 px-3 text-base text-foreground placeholder:text-muted-foreground/75 outline-none transition-[border-color,background-color,box-shadow] focus:border-ring/60 focus:bg-card focus:ring-2 focus:ring-ring/20 disabled:opacity-50 sm:text-sm",
        className,
      )}
      {...props}
    />
  );
}

export function Textarea({ className, ...props }: React.ComponentProps<"textarea">) {
  return (
    <textarea
      className={cn(
        "w-full resize-none rounded-[12px] border border-border bg-muted/70 px-3 py-2 text-base text-foreground placeholder:text-muted-foreground/75 outline-none transition-[border-color,background-color,box-shadow] focus:border-ring/60 focus:bg-card focus:ring-2 focus:ring-ring/20 disabled:opacity-50 sm:text-sm",
        className,
      )}
      {...props}
    />
  );
}

export function Kbd({ className, ...props }: React.ComponentProps<"kbd">) {
  return (
    <kbd
      data-slot="kbd"
      className={cn(
        "inline-flex h-5 min-w-5 items-center justify-center rounded-md border border-border bg-muted/80 px-1.5 font-sans text-[11px] font-medium text-muted-foreground",
        className,
      )}
      {...props}
    />
  );
}

export function Spinner({ className }: { className?: string }) {
  return (
    <span
      aria-hidden="true"
      className={cn(
        "inline-block size-3.5 shrink-0 animate-spin rounded-full border-2 border-current border-t-transparent",
        className,
      )}
    />
  );
}

export function Sheet({
  open,
  onOpenChange,
  side = "left",
  children,
  className,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  side?: "left" | "right";
  children: React.ReactNode;
  className?: string;
}) {
  return (
    <DialogPrimitive.Root open={open} onOpenChange={onOpenChange}>
      <DialogPrimitive.Portal>
        <DialogPrimitive.Backdrop className="dialog-backdrop fixed inset-0 z-50 transition-opacity duration-200 data-[ending-style]:opacity-0 data-[starting-style]:opacity-0" />
        <DialogPrimitive.Popup
          className={cn(
            "fixed inset-y-0 z-50 flex w-[min(86vw,340px)] flex-col bg-sidebar text-sidebar-foreground shadow-2xl outline-none transition-transform duration-200 ease-[var(--ease-spring)]",
            side === "left"
              ? "left-0 border-r border-sidebar-border data-[ending-style]:-translate-x-full data-[starting-style]:-translate-x-full"
              : "right-0 w-[min(96vw,540px)] border-l border-border bg-background data-[ending-style]:translate-x-full data-[starting-style]:translate-x-full",
            className,
          )}
        >
          {children}
        </DialogPrimitive.Popup>
      </DialogPrimitive.Portal>
    </DialogPrimitive.Root>
  );
}
