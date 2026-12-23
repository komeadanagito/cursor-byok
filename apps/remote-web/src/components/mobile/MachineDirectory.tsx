//! Mobile machine directory, passwordless host approvals, QR scanner, and Android/iOS live notification controls.
import {
  BellIcon,
  CheckIcon,
  ChevronRightIcon,
  LogOutIcon,
  MonitorIcon,
  QrCodeIcon,
  RefreshCwIcon,
  SettingsIcon,
  ShieldCheckIcon,
  SmartphoneIcon,
  Trash2Icon,
  XIcon,
} from "lucide-react";
import { useEffect, useState } from "react";

import { QueryOneWordmark } from "~/components/brand/QueryOneWordmark";
import { Badge } from "~/components/ui/badge";
import { Button } from "~/components/ui/button";
import { Input, Spinner } from "~/components/ui/primitives";
import { getCopy } from "~/lib/i18n";
import { cn } from "~/lib/utils";
import type { MobileEnvironment, RelayActivityCounts } from "~/transport/cloud";
import { useMobileStore } from "~/transport/mobileStore";
import {
  hasNativeBridge,
  nativePlatform,
  openLiveUpdateSettings,
  scanQrCode,
} from "~/transport/runtime";
import { useRemoteStore } from "~/transport/store";

const ACTIVITY_ORDER: {
  key: keyof RelayActivityCounts;
  tone: "warning" | "error" | "info" | "success";
  zh: string;
  en: string;
}[] = [
  { key: "waiting_for_approval", tone: "warning", zh: "待审批", en: "Approval" },
  { key: "waiting_for_input", tone: "warning", zh: "待输入", en: "Input" },
  { key: "failed", tone: "error", zh: "失败", en: "Failed" },
  { key: "running", tone: "info", zh: "运行中", en: "Working" },
  { key: "completed", tone: "success", zh: "已完成", en: "Done" },
];

function ActivityPills({ env, zh }: { env: MobileEnvironment; zh: boolean }) {
  if (!env.online) return null;
  const items = ACTIVITY_ORDER.filter((item) => (env.activity?.[item.key] ?? 0) > 0);
  if (!items.length) return null;
  return (
    <div className="mt-1.5 flex flex-wrap gap-1.5">
      {items.map((item) => (
        <Badge key={item.key} variant={item.tone} size="sm">
          <span>{zh ? item.zh : item.en}</span>
          <span className="tabular-nums">{env.activity[item.key]}</span>
        </Badge>
      ))}
    </div>
  );
}

function ToggleRow({
  label,
  description,
  checked,
  onChange,
}: {
  label: string;
  description?: string;
  checked: boolean;
  onChange: (next: boolean) => void;
}) {
  return (
    <label className="flex cursor-pointer items-center justify-between gap-3 py-2">
      <div className="min-w-0 flex-1">
        <div className="text-xs font-medium text-foreground">{label}</div>
        {description ? (
          <div className="mt-0.5 text-[11px] leading-snug text-muted-foreground">{description}</div>
        ) : null}
      </div>
      <input
        type="checkbox"
        checked={checked}
        onChange={(e) => onChange(e.target.checked)}
        className="size-4 shrink-0 rounded accent-primary"
      />
    </label>
  );
}

export function MachineDirectory() {
  const locale = useRemoteStore((s) => s.locale);
  const boot = useRemoteStore((s) => s.boot);

  const relayUrl = useMobileStore((s) => s.relayUrl);
  const accountToken = useMobileStore((s) => s.accountToken);
  const session = useMobileStore((s) => s.session);
  const hostRequests = useMobileStore((s) => s.hostRequests);
  const directMachines = useMobileStore((s) => s.directMachines);
  const pushPrefs = useMobileStore((s) => s.pushPrefs);
  const keepAliveEnabled = useMobileStore((s) => s.keepAliveEnabled);
  const supportsLiveUpdateSettings = useMobileStore((s) => s.supportsLiveUpdateSettings);
  const busy = useMobileStore((s) => s.busy);
  const error = useMobileStore((s) => s.error);

  const refreshDirectory = useMobileStore((s) => s.refreshDirectory);
  const signOut = useMobileStore((s) => s.signOut);
  const logoutRemoteDevice = useMobileStore((s) => s.logoutRemoteDevice);
  const decideHost = useMobileStore((s) => s.decideHost);
  const openMachine = useMobileStore((s) => s.openMachine);
  const connectPairingUrl = useMobileStore((s) => s.connectPairingUrl);
  const removeDirectMachine = useMobileStore((s) => s.removeDirectMachine);
  const updatePushPrefs = useMobileStore((s) => s.updatePushPrefs);
  const toggleKeepAlive = useMobileStore((s) => s.toggleKeepAlive);

  const copy = getCopy(locale);
  const [showPrefs, setShowPrefs] = useState(false);
  const [manualQr, setManualQr] = useState("");
  const [showManualInput, setShowManualInput] = useState(false);

  // Periodically poll directory while visible so online status & host requests stay fresh.
  useEffect(() => {
    if (!accountToken) return;
    const timer = window.setInterval(() => {
      if (!document.hidden) void refreshDirectory();
    }, 10_000);
    return () => window.clearInterval(timer);
  }, [accountToken, refreshDirectory]);

  const handleScanQr = async () => {
    const scanned = await scanQrCode();
    if (scanned) {
      connectPairingUrl(scanned, (target, sid) => void boot(target, sid));
    }
  };

  const onlyWhenNeeded = !pushPrefs.notifyOnCompletion && !pushPrefs.notifyOnFailure;
  const isAndroid = nativePlatform() === "android";

  return (
    <div className="flex h-full w-full flex-col overflow-hidden bg-background text-foreground">
      {/* Top Bar */}
      <header className="surface-glass flex shrink-0 items-center justify-between gap-2 border-b border-border/75 px-3 pt-[max(0.625rem,env(safe-area-inset-top))] pb-2.5 sm:px-5 sm:pb-3">
        <div className="min-w-0">
          <QueryOneWordmark suffix="remote" />
          {session?.user?.email ? (
            <div className="truncate text-[11px] text-muted-foreground">{session.user.email}</div>
          ) : null}
        </div>
        <div className="flex shrink-0 items-center gap-1 sm:gap-1.5">
          {hasNativeBridge() ? (
            <Button
              variant="ghost"
              size="icon-sm-pill"
              className="q-capsule"
              aria-label={copy.mobile.scanQr}
              onClick={() => void handleScanQr()}
            >
              <QrCodeIcon className="size-4" />
            </Button>
          ) : null}
          {accountToken ? (
            <>
              <Button
                variant="ghost"
                size="icon-sm-pill"
                className="q-capsule"
                disabled={busy}
                aria-label={copy.diff.refresh}
                onClick={() => void refreshDirectory()}
              >
                <RefreshCwIcon className={cn("size-3.5", busy && "animate-spin")} />
              </Button>
              <Button
                variant={showPrefs ? "default" : "ghost"}
                size="icon-sm-pill"
                className="q-capsule"
                aria-label={isAndroid ? copy.mobile.pushSettings : copy.mobile.signedInDevices}
                onClick={() => setShowPrefs((v) => !v)}
              >
                <SettingsIcon className="size-4" />
              </Button>
            </>
          ) : (
            <Button
              size="sm-pill"
              variant="outline"
              onClick={() => useMobileStore.setState({ view: "connect" })}
            >
              {copy.mobile.signIn}
            </Button>
          )}
        </div>
      </header>

      <main className="min-h-0 flex-1 overflow-y-auto px-3 py-3.5 pb-[max(1.25rem,env(safe-area-inset-bottom))] sm:px-5 sm:py-4">
        <div className="mx-auto w-full max-w-lg space-y-4 md:max-w-2xl md:space-y-5">
          {error ? (
            <div className="rounded-2xl border border-error/25 bg-error-surface px-3.5 py-2.5 text-xs text-error-foreground">
              {error}
            </div>
          ) : null}

          {/* Collapsible Push / Live Updates / Signed-in Devices Settings */}
          {showPrefs && accountToken ? (
            <section className="rounded-[20px] border border-border bg-card p-4 space-y-3">
              <div className="flex items-center gap-2 text-xs font-semibold text-foreground">
                <BellIcon className="size-4" />
                <span>{isAndroid ? copy.mobile.pushSettings : copy.mobile.signedInDevices}</span>
              </div>
              {isAndroid ? (
                <div className="divide-y divide-border/60">
                  <ToggleRow
                    label={copy.mobile.liveUpdates}
                    description={copy.mobile.liveUpdatesDesc}
                    checked={pushPrefs.liveActivitiesEnabled}
                    onChange={(liveActivitiesEnabled) =>
                      void updatePushPrefs({ liveActivitiesEnabled })
                    }
                  />
                  <ToggleRow
                    label={copy.mobile.alerts}
                    checked={pushPrefs.notificationsEnabled}
                    onChange={(notificationsEnabled) =>
                      void updatePushPrefs({ notificationsEnabled })
                    }
                  />
                  {pushPrefs.notificationsEnabled ? (
                    <ToggleRow
                      label={copy.mobile.onlyWhenNeeded}
                      checked={onlyWhenNeeded}
                      onChange={(only) =>
                        void updatePushPrefs({
                          notifyOnApproval: true,
                          notifyOnInput: true,
                          notifyOnCompletion: !only,
                          notifyOnFailure: !only,
                        })
                      }
                    />
                  ) : null}
                  <ToggleRow
                    label={copy.mobile.hideTitles}
                    checked={pushPrefs.hideTitles}
                    onChange={(hideTitles) => void updatePushPrefs({ hideTitles })}
                  />
                  <ToggleRow
                    label={copy.mobile.keepAlive}
                    description={copy.mobile.keepAliveDesc}
                    checked={keepAliveEnabled}
                    onChange={(enabled) => void toggleKeepAlive(enabled)}
                  />
                </div>
              ) : null}

              {supportsLiveUpdateSettings ? (
                <Button
                  size="sm-pill"
                  variant="outline"
                  className="w-full"
                  onClick={() => void openLiveUpdateSettings()}
                >
                  {copy.mobile.openLiveUpdateSettings}
                </Button>
              ) : null}

              {session?.devices && session.devices.length > 0 ? (
                <div className="border-t border-border/70 pt-3 space-y-2">
                  <div className="text-[11px] font-medium text-muted-foreground">
                    {copy.mobile.signedInDevices} ({session.devices.length})
                  </div>
                  <div className="space-y-1.5">
                    {session.devices.map((dev) => (
                      <div
                        key={dev.id}
                        className="flex items-center justify-between gap-2 rounded-xl bg-muted/45 px-3 py-2 text-xs"
                      >
                        <div className="flex min-w-0 items-center gap-2">
                          <SmartphoneIcon className="size-3.5 shrink-0 text-muted-foreground" />
                          <span className="truncate font-medium">{dev.name}</span>
                          {dev.current ? (
                            <Badge variant="secondary" size="sm">
                              {copy.zh ? "本机" : "Current"}
                            </Badge>
                          ) : null}
                        </div>
                        {!dev.current ? (
                          <Button
                            size="xs-pill"
                            variant="ghost-destructive"
                            onClick={() => void logoutRemoteDevice(dev.id)}
                          >
                            {copy.mobile.removeDevice}
                          </Button>
                        ) : null}
                      </div>
                    ))}
                  </div>
                </div>
              ) : null}

              <div className="border-t border-border/70 pt-3">
                <Button
                  size="sm-pill"
                  variant="ghost-destructive"
                  className="w-full"
                  onClick={() => void signOut()}
                >
                  <LogOutIcon className="size-3.5" />
                  <span>{copy.mobile.signOut}</span>
                </Button>
              </div>
            </section>
          ) : null}

          {/* Pending Passwordless Host Binding Requests */}
          {hostRequests.length > 0 ? (
            <section className="space-y-2.5">
              <h2 className="flex items-center gap-1.5 px-1 text-xs font-semibold text-muted-foreground">
                <ShieldCheckIcon className="size-3.5" />
                <span>{copy.mobile.hostRequests}</span>
              </h2>
              {hostRequests.map((req) => (
                <div
                  key={req.requestId}
                  className="rounded-[20px] border border-warning/30 bg-card p-4 space-y-2.5"
                >
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-sm font-semibold">{req.reported.hostName}</span>
                    <span className="text-[11px] text-muted-foreground">
                      {[req.reported.platform, req.reported.arch].filter(Boolean).join(" · ")}
                    </span>
                  </div>
                  {req.verifiedCode ? (
                    <div className="rounded-xl border border-border bg-muted/50 px-3 py-2 text-center font-mono text-lg font-semibold tracking-[0.2em]">
                      {req.verifiedCode}
                    </div>
                  ) : null}
                  <p className="text-[11px] text-muted-foreground">{copy.mobile.matchCodeHint}</p>
                  <div className="flex items-center gap-2">
                    <Button
                      size="sm-pill"
                      variant="outline"
                      className="flex-1"
                      disabled={busy}
                      onClick={() => void decideHost(req, false)}
                    >
                      <XIcon className="size-3.5" />
                      <span>{copy.mobile.rejectHost}</span>
                    </Button>
                    {req.verifiedCode && req.status === "pending" ? (
                      <Button
                        size="sm-pill"
                        className="flex-1"
                        disabled={busy}
                        onClick={() => void decideHost(req, true)}
                      >
                        <CheckIcon className="size-3.5" />
                        <span>{copy.mobile.approveHost}</span>
                      </Button>
                    ) : null}
                  </div>
                </div>
              ))}
            </section>
          ) : null}

          {/* Linked Account Computers */}
          {accountToken ? (
            <section className="space-y-2.5">
              <div className="flex items-center justify-between px-1">
                <h2 className="text-xs font-semibold text-muted-foreground">
                  {copy.mobile.machines}
                </h2>
                <span className="font-mono text-[10px] text-muted-foreground/80">
                  {new URL(relayUrl).host}
                </span>
              </div>

              {busy && !session ? (
                <div className="flex items-center justify-center py-10">
                  <Spinner />
                </div>
              ) : (session?.environments.length ?? 0) === 0 ? (
                <div className="rounded-[20px] border border-border bg-card p-6 text-center space-y-2">
                  <MonitorIcon className="mx-auto size-6 text-muted-foreground" />
                  <div className="text-sm font-medium">{copy.mobile.noMachines}</div>
                  <p className="text-xs leading-relaxed text-muted-foreground">
                    {copy.mobile.noMachinesHint}
                  </p>
                </div>
              ) : (
                <div className="grid grid-cols-1 gap-2 md:grid-cols-2">
                  {session?.environments.map((env) => (
                    <button
                      key={env.id}
                      type="button"
                      disabled={!env.online}
                      onClick={() =>
                        openMachine(
                          { relayUrl, machineId: env.id, name: env.name },
                          (target, sid) => void boot(target, sid),
                        )
                      }
                      className={cn(
                        "flex w-full items-center gap-3 rounded-[18px] border border-border bg-card px-4 py-3.5 text-left transition-colors",
                        env.online
                          ? "cursor-pointer hover:border-input active:bg-accent/50"
                          : "opacity-60",
                      )}
                    >
                      <div className="flex size-10 shrink-0 items-center justify-center rounded-2xl bg-secondary text-foreground">
                        <MonitorIcon className="size-5" />
                      </div>
                      <div className="min-w-0 flex-1">
                        <div className="flex items-center gap-2">
                          <span className="truncate text-sm font-semibold">{env.name}</span>
                          <span
                            className={cn(
                              "inline-flex items-center gap-1 text-[11px]",
                              env.online ? "text-success-foreground" : "text-muted-foreground",
                            )}
                          >
                            <span
                              className={cn(
                                "size-1.5 rounded-full",
                                env.online ? "bg-success" : "bg-muted-foreground/50",
                              )}
                            />
                            {env.online ? copy.mobile.online : copy.mobile.offline}
                          </span>
                        </div>
                        <ActivityPills env={env} zh={copy.zh} />
                      </div>
                      {env.online ? (
                        <ChevronRightIcon className="size-4 shrink-0 text-muted-foreground" />
                      ) : null}
                    </button>
                  ))}
                </div>
              )}
            </section>
          ) : null}

          {/* Direct QR-Paired Computers */}
          {directMachines.length > 0 ? (
            <section className="space-y-2.5">
              <h2 className="px-1 text-xs font-semibold text-muted-foreground">
                {copy.mobile.directMachines}
              </h2>
              <div className="space-y-2">
                {directMachines.map((item) => (
                  <div
                    key={`${item.relayUrl}:${item.machineId}`}
                    className="flex items-center gap-2 rounded-[18px] border border-border bg-card px-4 py-3"
                  >
                    <button
                      type="button"
                      onClick={() =>
                        openMachine(
                          {
                            relayUrl: item.relayUrl,
                            machineId: item.machineId,
                            name: item.name,
                          },
                          (target, sid) => void boot(target, sid),
                        )
                      }
                      className="flex min-w-0 flex-1 cursor-pointer items-center gap-3 text-left"
                    >
                      <MonitorIcon className="size-4 shrink-0 text-muted-foreground" />
                      <div className="min-w-0">
                        <div className="truncate text-sm font-medium">{item.name}</div>
                        <div className="truncate font-mono text-[10px] text-muted-foreground">
                          {new URL(item.relayUrl).host}
                        </div>
                      </div>
                    </button>
                    <Button
                      size="icon-xs"
                      variant="ghost-muted"
                      aria-label="Remove"
                      onClick={() => removeDirectMachine(item.relayUrl, item.machineId)}
                    >
                      <Trash2Icon className="size-3.5" />
                    </Button>
                  </div>
                ))}
              </div>
            </section>
          ) : null}

          {/* Quick Paste Pairing Link */}
          <div className="pt-2">
            {showManualInput ? (
              <form
                onSubmit={(e) => {
                  e.preventDefault();
                  if (manualQr.trim()) {
                    connectPairingUrl(manualQr, (target, sid) => void boot(target, sid));
                    setManualQr("");
                    setShowManualInput(false);
                  }
                }}
                className="flex gap-2"
              >
                <Input
                  type="url"
                  autoCapitalize="none"
                  value={manualQr}
                  onChange={(e) => setManualQr(e.target.value)}
                  placeholder="https://remote.queryone.casa/m/.../#..."
                  className="flex-1 font-mono text-xs"
                />
                <Button type="submit" size="sm-pill" disabled={!manualQr.trim()}>
                  {copy.mobile.connectLink}
                </Button>
              </form>
            ) : (
              <Button
                variant="outline"
                size="sm-pill"
                className="w-full"
                onClick={() =>
                  hasNativeBridge() ? void handleScanQr() : setShowManualInput(true)
                }
              >
                <QrCodeIcon className="size-3.5" />
                <span>{hasNativeBridge() ? copy.mobile.scanQr : copy.mobile.pasteLink}</span>
              </Button>
            )}
          </div>
        </div>
      </main>
    </div>
  );
}
