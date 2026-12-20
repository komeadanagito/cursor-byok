//! T3 Code Button & InlineButton primitives styled with QueryOne ink-black CTAs and spring press feedback.
import { mergeProps } from "@base-ui/react/merge-props";
import { useRender } from "@base-ui/react/use-render";
import { cva, type VariantProps } from "class-variance-authority";
import type * as React from "react";

import { cn } from "~/lib/utils";

const buttonVariants = cva(
  "relative inline-flex shrink-0 cursor-pointer items-center justify-center gap-1.5 whitespace-nowrap rounded-[var(--control-radius)] border font-medium text-sm outline-none transition-[background-color,border-color,color,box-shadow,transform] duration-150 ease-[var(--ease-spring)] active:scale-[0.97] focus-visible:ring-2 focus-visible:ring-ring/50 disabled:pointer-events-none disabled:opacity-50 [&_svg]:pointer-events-none [&_svg]:shrink-0 [&_svg:not([class*='size-'])]:size-4",
  {
    defaultVariants: {
      size: "default",
      variant: "default",
    },
    variants: {
      size: {
        default: "h-8 px-3",
        sm: "h-7 gap-1.5 px-2.5 text-xs",
        xs: "h-6 gap-1 px-2 text-xs",
        lg: "h-9 px-4 text-sm",
        pill: "h-8 rounded-full px-3.5 text-xs",
        "sm-pill": "h-7 rounded-full px-3 text-xs",
        "xs-pill": "h-6 rounded-full px-2.5 text-xs",
        icon: "size-8",
        "icon-sm": "size-7",
        "icon-xs": "size-6 [&_svg:not([class*='size-'])]:size-3.5",
        "icon-pill": "size-8 rounded-full",
        "icon-sm-pill": "size-7 rounded-full",
      },
      variant: {
        default:
          "border-primary bg-primary text-primary-foreground shadow-xs hover:bg-[var(--primary-hover)]",
        destructive:
          "border-destructive bg-destructive text-white shadow-xs hover:bg-destructive/90",
        outline:
          "border-border bg-card text-foreground hover:bg-accent hover:border-input",
        secondary:
          "border-transparent bg-secondary text-secondary-foreground hover:bg-accent",
        ghost:
          "border-transparent text-foreground hover:bg-accent data-[pressed]:bg-accent",
        "ghost-muted":
          "border-transparent text-muted-foreground hover:bg-accent hover:text-foreground data-[pressed]:bg-accent",
        "ghost-destructive":
          "border-transparent text-muted-foreground hover:bg-error-surface hover:text-destructive",
        glass:
          "surface-glass border-[var(--glass-border)] text-foreground hover:bg-[var(--glass-surface-strong)]",
      },
    },
  },
);

export type ButtonVariant = NonNullable<VariantProps<typeof buttonVariants>["variant"]>;
export type ButtonSize = NonNullable<VariantProps<typeof buttonVariants>["size"]>;

export interface ButtonProps extends useRender.ComponentProps<"button"> {
  variant?: ButtonVariant;
  size?: ButtonSize;
}

export function Button({ className, variant, size, render, ...props }: ButtonProps) {
  const defaultProps = {
    className: cn(buttonVariants({ className, size, variant })),
    "data-slot": "button",
    type: render ? undefined : ("button" as const),
  };

  return useRender({
    defaultTagName: "button",
    props: mergeProps<"button">(defaultProps, props),
    render,
  });
}

export function InlineButton({
  className,
  tone = "muted",
  ...props
}: React.ComponentProps<"button"> & { tone?: "default" | "muted" | "destructive" }) {
  return (
    <button
      type="button"
      className={cn(
        "inline-flex shrink-0 cursor-pointer items-center gap-1 font-medium text-xs underline-offset-2 transition-colors hover:underline focus-visible:outline-2 focus-visible:outline-ring disabled:pointer-events-none disabled:opacity-50",
        tone === "default" && "text-foreground",
        tone === "muted" && "text-muted-foreground hover:text-foreground",
        tone === "destructive" && "text-destructive hover:text-destructive/80",
        className,
      )}
      {...props}
    />
  );
}

export { buttonVariants };
