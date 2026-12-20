//! Editorial QueryOne italic serif wordmark.
import { cn } from "~/lib/utils";

export function QueryOneWordmark({
  suffix = "remote",
  className,
}: {
  suffix?: string;
  className?: string;
}) {
  return (
    <span className={cn("q-wordmark inline-flex items-baseline text-[19px] text-foreground", className)}>
      <span>QueryOne</span>
      {suffix ? <span className="q-wordmark-suffix">{suffix}</span> : null}
    </span>
  );
}
