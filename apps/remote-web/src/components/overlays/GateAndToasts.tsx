//! Pairing/connecting GateScreen and floating Liquid Glass Toast notifications.
import { ArrowLeftIcon, Link2Icon, QrCodeIcon, RefreshCwIcon, XIcon } from "lucide-react";

import { QueryOneWordmark } from "~/components/brand/QueryOneWordmark";
import { Button } from "~/components/ui/button";
import { Spinner } from "~/components/ui/primitives";
import { getCopy } from "~/lib/i18n";
import { cn } from "~/lib/utils";
import { isRelayMount } from "~/transport/link";
import { useMobileStore } from "~/transport/mobileStore";
import { hasNativeBridge, scanQrCode } from "~/transport/runtime";
import { useRemoteStore } from "~/transport/store";

export function GateScreen() {
  const gate = useRemoteStore((s) => s.gate);
  const approvalTicket = useRemoteStore((s) => s.approvalTicket);
  const locale = useRemoteStore((s) => s.locale);
  const boot = useRemoteStore((s) => s.boot);
  const reconnect = useRemoteStore((s) => s.reconnect);
  const disconnect = useRemoteStore((s) => s.disconnect);
  const cancelApproval = useRemoteStore((s) => s.cancelApproval);
  const toast = useRemoteStore((s) => s.toast);
  const mobileMode = useMobileStore((s) => s.mobileMode);
  const leaveWorkspace = useMobileStore((s) => s.leaveWorkspace);
  const connectPairingUrl = useMobileStore((s) => s.connectPairingUrl);
  const copy = getCopy(locale);
  const relayMounted = isRelayMount();
  const canScanQr = mobileMode && hasNativeBridge();

  const handleScanQr = async () => {
    const scanned = await scanQrCode();
    if (!scanned) return;
    const ok = connectPairingUrl(scanned, (target, sid) => void boot(target, sid));
    if (!ok) toast(copy.mobile.invalidQr, "error");
  };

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
              : gate === "relay_unsupported"
                ? copy.gate.relayUnsupported
                : copy.gate.unpaired;

  return (
    <div className="flex h-full w-full items-center justify-center bg-background p-4 sm:p-6">
      <div className="dialog-glass q-fade-up flex w-full max-w-sm flex-col items-center rounded-[22px] p-6 text-center sm:p-8">
        <QueryOneWordmark suffix="remote" className="text-[22px] sm:text-[24px]" />

        <div className="mt-5 flex size-11 items-center justify-center rounded-2xl border border-border bg-card text-foreground sm:mt-6">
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
            <div className="mt-5 flex flex-wrap items-center justify-center gap-2 sm:mt-6">
              {canScanQr ? (
                <Button size="pill" onClick={() => void handleScanQr()}>
                  <QrCodeIcon className="size-3.5" />
                  <span>{copy.mobile.scanQr}</span>
                </Button>
              ) : null}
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
              <div className="mt-5 flex flex-wrap items-center justify-center gap-2 sm:mt-6">
                {canScanQr ? (
                  <Button size="pill" onClick={() => void handleScanQr()}>
                    <QrCodeIcon className="size-3.5" />
                    <span>{copy.mobile.scanQr}</span>
                  </Button>
                ) : null}
                <Button variant={canScanQr ? "secondary" : "default"} size="pill" onClick={() => reconnect()}>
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
      className="pointer-events-none fixed inset-x-3 bottom-3 z-[160] flex max-w-sm flex-col gap-2 sm:inset-x-auto sm:right-4 sm:bottom-4"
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
