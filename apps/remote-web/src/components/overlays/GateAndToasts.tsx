//! Pairing/connecting GateScreen and floating Liquid Glass Toast notifications.
import { ArrowLeftIcon, Link2Icon, RefreshCwIcon, XIcon } from "lucide-react";

import { QueryOneWordmark } from "~/components/brand/QueryOneWordmark";
import { Button } from "~/components/ui/button";
import { Spinner } from "~/components/ui/primitives";
import { getCopy } from "~/lib/i18n";
import { cn } from "~/lib/utils";
import { isRelayMount } from "~/transport/link";
import { useRemoteStore } from "~/transport/store";

export function GateScreen() {
  const gate = useRemoteStore((s) => s.gate);
  const locale = useRemoteStore((s) => s.locale);
  const boot = useRemoteStore((s) => s.boot);
  const copy = getCopy(locale);
  const relayMounted = isRelayMount();

  const message =
    gate === "connecting"
      ? copy.gate.connecting
      : gate === "expired"
        ? copy.gate.expired
        : copy.gate.unpaired;

  return (
    <div className="flex h-full w-full items-center justify-center bg-background p-6">
      <div className="dialog-glass q-fade-up flex w-full max-w-sm flex-col items-center rounded-[22px] p-8 text-center">
        <QueryOneWordmark suffix="remote" className="text-[24px]" />

        <div className="mt-6 flex size-11 items-center justify-center rounded-2xl border border-border bg-card text-foreground">
          {gate === "connecting" ? (
            <Spinner className="size-4" />
          ) : (
            <Link2Icon className="size-5 text-muted-foreground" />
          )}
        </div>

        <p className="mt-4 text-sm leading-relaxed text-muted-foreground">{message}</p>

        {gate !== "connecting" ? (
          <div className="mt-6 flex flex-wrap items-center justify-center gap-2">
            <Button size="pill" onClick={() => void boot()}>
              <RefreshCwIcon className="size-3.5" />
              <span>{copy.gate.retry}</span>
            </Button>
            {relayMounted ? (
              <a
                href="/"
                className="inline-flex h-8 items-center gap-1.5 rounded-full border border-border bg-card px-3.5 text-xs font-medium text-foreground transition-colors hover:bg-accent"
              >
                <ArrowLeftIcon className="size-3.5" />
                <span>{copy.gate.backDashboard}</span>
              </a>
            ) : null}
          </div>
        ) : null}
      </div>
    </div>
  );
}

export function ToastHost() {
  const toasts = useRemoteStore((s) => s.toasts);
  const dismissToast = useRemoteStore((s) => s.dismissToast);

  if (!toasts.length) return null;

  return (
    <div
      aria-live="polite"
      className="pointer-events-none fixed right-4 bottom-4 z-[160] flex max-w-sm flex-col gap-2"
    >
      {toasts.map((item) => (
        <div
          key={item.id}
          className={cn(
            "dropdown-glass q-fade-up pointer-events-auto flex items-center gap-2.5 rounded-full px-4 py-2 text-xs font-medium text-foreground",
            item.tone === "error" && "border-error/30 text-error-foreground",
            item.tone === "success" && "border-success/30 text-success-foreground",
          )}
        >
          <span className="min-w-0 flex-1">{item.text}</span>
          <button
            type="button"
            aria-label="Dismiss"
            onClick={() => dismissToast(item.id)}
            className="cursor-pointer opacity-60 transition-opacity hover:opacity-100"
          >
            <XIcon className="size-3.5" />
          </button>
        </div>
      ))}
    </div>
  );
}
