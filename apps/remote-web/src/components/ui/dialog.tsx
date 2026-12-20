//! T3 Code Dialog primitive powered by @base-ui/react with QueryOne Apple Liquid Glass surface.
import { Dialog as DialogPrimitive } from "@base-ui/react/dialog";
import { XIcon } from "lucide-react";
import type * as React from "react";

import { cn } from "~/lib/utils";
import { Button } from "./button";

export const Dialog = DialogPrimitive.Root;
export const DialogTrigger = DialogPrimitive.Trigger;
export const DialogClose = DialogPrimitive.Close;

export function DialogPopup({
  className,
  children,
  size = "md",
  ...props
}: DialogPrimitive.Popup.Props & {
  size?: "sm" | "md" | "lg" | "xl";
}) {
  return (
    <DialogPrimitive.Portal>
      <DialogPrimitive.Backdrop className="dialog-backdrop fixed inset-0 z-50 transition-opacity duration-200 data-[ending-style]:opacity-0 data-[starting-style]:opacity-0" />
      <div className="fixed inset-0 z-50 flex items-center justify-center p-4 max-sm:items-end max-sm:p-0">
        <DialogPrimitive.Popup
          data-slot="dialog-popup"
          className={cn(
            "dialog-glass relative flex max-h-[min(86dvh,760px)] w-full flex-col overflow-hidden rounded-[20px] text-popover-foreground outline-none transition-[transform,opacity] duration-200 ease-[var(--ease-spring)] data-[ending-style]:scale-[0.97] data-[starting-style]:scale-[0.97] data-[ending-style]:opacity-0 data-[starting-style]:opacity-0",
            "max-sm:max-h-[88dvh] max-sm:max-w-none max-sm:rounded-b-none max-sm:rounded-t-[22px] max-sm:border-x-0 max-sm:border-b-0 max-sm:data-[starting-style]:translate-y-4 max-sm:data-[ending-style]:translate-y-4",
            size === "sm" && "max-w-sm",
            size === "md" && "max-w-lg",
            size === "lg" && "max-w-2xl",
            size === "xl" && "max-w-4xl",
            className,
          )}
          {...props}
        >
          {children}
        </DialogPrimitive.Popup>
      </div>
    </DialogPrimitive.Portal>
  );
}

export function DialogHeader({
  title,
  description,
  onClose,
  className,
}: {
  title: React.ReactNode;
  description?: React.ReactNode;
  onClose?: () => void;
  className?: string;
}) {
  return (
    <div
      className={cn(
        "flex shrink-0 items-start justify-between gap-3 border-b border-border/70 px-5 py-4",
        className,
      )}
    >
      <div className="min-w-0">
        <DialogPrimitive.Title className="text-base font-semibold tracking-[-0.02em] text-foreground">
          {title}
        </DialogPrimitive.Title>
        {description ? (
          <DialogPrimitive.Description className="mt-1 text-xs leading-relaxed text-muted-foreground">
            {description}
          </DialogPrimitive.Description>
        ) : null}
      </div>
      <DialogPrimitive.Close
        render={
          <Button
            variant="ghost-muted"
            size="icon-sm-pill"
            aria-label="Close"
            onClick={onClose}
          />
        }
      >
        <XIcon className="size-4" />
      </DialogPrimitive.Close>
    </div>
  );
}
