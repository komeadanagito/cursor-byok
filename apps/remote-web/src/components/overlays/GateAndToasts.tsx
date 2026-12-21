//! Pairing/connecting GateScreen and floating Liquid Glass Toast notifications.
import { ArrowLeftIcon, Link2Icon, RefreshCwIcon, XIcon } from "lucide-react";

import { QueryOneWordmark } from "~/components/brand/QueryOneWordmark";
import { Button } from "~/components/ui/button";
import { Spinner } from "~/components/ui/primitives";
import { getCopy } from "~/lib/i18n";
import { cn } from "~/lib/utils";
import { isRelayMount } from "~/transport/link";
import { useMobileStore } from "~/transport/mobileStore";
import { useRemoteStore } from "~/transport/store";

export function GateScreen() {
  const gate = useRemoteStore((s) => s.gate);
  const approvalTicket = useRemoteStore((s) => s.approvalTicket);
  const locale = useRemoteStore((s) => s.locale);
  const reconnect = useRemoteStore((s) => s.reconnect);
  const disconnect = useRemoteStore((s) => s.disconnect);
  const cancelApproval = useRemoteStore((s) => s.cancelApproval);
  const mobileMode = useMobileStore((s) => s.mobileMode);
  const leaveWorkspace = useMobileStore((s) => s.leaveWorkspace);
  const copy = getCopy(locale);
  const relayMounted = isRelayMount();

  const message =
    gate === "connecting"
      ? copy.gate.connecting
      : gate === "waiting"
        ? copy.gate.waitingHint
        : gate === "denied"
          ? copy.gate.denied
          : gate === "limited"
            ? copy.gate.limited
            : gate === "expired"
              ? copy.gate.expired
              : copy.gate.unpaired;

  return (
    <div className="flex h-full w-full items-center justify-center bg-background p-6">
      <div className="dialog-glass q-fade-up flex w-full max-w-sm flex-col items-center rounded-[22px] p-8 text-center">
        <QueryOneWordmark suffix="remote" className="text-[24px]" />

        <div className="mt-6 flex size-11 items-center justify-center rounded-2xl border border-border bg-card text-foreground">
          {gate === "connecting" || gate === "waiting" ? (
            <Spinner className="size-4" />
          ) : (
            <Link2Icon className="size-5 text-muted-foreground" />
          )}
        </div>

        {gate === "waiting" && approvalTicket ? (
          <>
            <h2 className="mt-4 text-sm font-semibold text-foreground">{copy.gate.waitingTitle}</h2>
            <p className="mt-1.5 text-xs leading-relaxed text-muted-foreground">{message}</p>
            <div className="mt-4 w-full rounded-2xl border border-border bg-card px-4 py-3 font-mono text-2xl font-semibold tracking-[0.22em] text-foreground tabular-nums select-all">
              {approvalTicket.code}
            </div>
            <div className="mt-6 flex flex-wrap items-center justify-center gap-2">
              <Button variant="secondary" size="pill" onClick={() => void cancelApproval()}>
                <span>{copy.gate.cancelRequest}</span>
              </Button>
              {mobileMode ? (
                <Button
                  variant="outline"
                  size="pill"
                  onClick={() => leaveWorkspace(disconnect)}
                >
                  <ArrowLeftIcon className="size-3.5" />
                  <span>{copy.gate.backDashboard}</span>
                </Button>
              ) : relayMounted ? (
                <a
                  href="/"
                  className="q-capsule inline-flex h-8 items-center gap-1.5 px-3.5 text-xs font-medium text-foreground"
                >
                  <ArrowLeftIcon className="size-3.5" />
                  <span>{copy.gate.backDashboard}</span>
                </a>
              ) : null}
            </div>
          </>
        ) : (
          <>
            <p className="mt-4 text-sm leading-relaxed text-muted-foreground">{message}</p>

            {gate !== "connecting" ? (
              <div className="mt-6 flex flex-wrap items-center justify-center gap-2">
                <Button size="pill" onClick={() => reconnect()}>
                  <RefreshCwIcon className="size-3.5" />
                  <span>{copy.gate.retry}</span>
                </Button>
                {mobileMode ? (
                  <Button
                    variant="outline"
                    size="pill"
                    onClick={() => leaveWorkspace(disconnect)}
                  >
                    <ArrowLeftIcon className="size-3.5" />
                    <span>{copy.gate.backDashboard}</span>
                  </Button>
                ) : relayMounted ? (
                  <a
                    href="/"
                    className="q-capsule inline-flex h-8 items-center gap-1.5 px-3.5 text-xs font-medium text-foreground"
                  >
                    <ArrowLeftIcon className="size-3.5" />
                    <span>{copy.gate.backDashboard}</span>
                  </a>
                ) : null}
              </div>
            ) : null}
          </>
        )}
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
