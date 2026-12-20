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
    <span
      className={cn("q-wordmark inline-flex items-center text-[19px] text-foreground", className)}
      aria-label={suffix ? `QueryOne api ${suffix}` : "QueryOne api"}
    >
      <span className="inline-flex items-baseline">
        <span>QueryOne</span>
        <span className="q-wordmark-suffix">api</span>
      </span>
      {suffix ? <span className="q-wordmark-badge">{suffix}</span> : null}
    </span>
  );
}
