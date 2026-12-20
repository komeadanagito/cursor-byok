//! T3 Code Badge primitive adapted to QueryOne pill geometry and neutral/semantic tones.
import { cva, type VariantProps } from "class-variance-authority";
import type * as React from "react";

import { cn } from "~/lib/utils";

const badgeVariants = cva(
  "inline-flex shrink-0 items-center justify-center gap-1 whitespace-nowrap rounded-full border border-transparent font-medium tabular-nums [&_svg]:pointer-events-none [&_svg]:shrink-0 [&_svg:not([class*='size-'])]:size-3",
  {
    defaultVariants: {
      size: "default",
      variant: "secondary",
    },
    variants: {
      size: {
        sm: "h-4.5 px-1.5 text-[10px] leading-none",
        default: "h-5 px-2 text-[11px] leading-none",
        lg: "h-6 px-2.5 text-xs",
      },
      variant: {
        default: "bg-primary text-primary-foreground",
        secondary: "bg-secondary text-secondary-foreground",
        outline: "border-border bg-card text-foreground",
        info: "bg-info/10 text-info-foreground",
        success: "bg-success/10 text-success-foreground",
        warning: "bg-warning/12 text-warning-foreground",
        error: "bg-error/12 text-error-foreground",
      },
    },
  },
);

export function Badge({
  className,
  variant,
  size,
  ...props
}: React.ComponentProps<"span"> & VariantProps<typeof badgeVariants>) {
  return (
    <span
      data-slot="badge"
      className={cn(badgeVariants({ className, size, variant }))}
      {...props}
    />
  );
}
