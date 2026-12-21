//! Mobile app sign-in, self-hosted relay URL configuration, 2FA verification, and QR scan entry.
import { ArrowLeftIcon, Link2Icon, QrCodeIcon, ServerIcon } from "lucide-react";
import { useState } from "react";

import { QueryOneWordmark } from "~/components/brand/QueryOneWordmark";
import { Button } from "~/components/ui/button";
import { Input, Spinner } from "~/components/ui/primitives";
import { getCopy } from "~/lib/i18n";
import { useMobileStore } from "~/transport/mobileStore";
import { hasNativeBridge, scanQrCode } from "~/transport/runtime";
import { useRemoteStore } from "~/transport/store";

export function RelayConnectScreen() {
  const locale = useRemoteStore((s) => s.locale);
  const boot = useRemoteStore((s) => s.boot);
  const relayUrl = useMobileStore((s) => s.relayUrl);
  const challenge = useMobileStore((s) => s.challenge);
  const busy = useMobileStore((s) => s.busy);
  const error = useMobileStore((s) => s.error);
  const directMachines = useMobileStore((s) => s.directMachines);

  const setRelayUrl = useMobileStore((s) => s.setRelayUrl);
  const signIn = useMobileStore((s) => s.signIn);
  const verify2fa = useMobileStore((s) => s.verify2fa);
  const cancel2fa = useMobileStore((s) => s.cancel2fa);
  const connectPairingUrl = useMobileStore((s) => s.connectPairingUrl);

  const copy = getCopy(locale);
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [totp, setTotp] = useState("");
  const [manualLink, setManualLink] = useState("");
  const [showManual, setShowManual] = useState(false);

  const errorText =
    error === "invalid_relay"
      ? copy.mobile.invalidRelay
      : error === "invalid_qr"
        ? copy.mobile.invalidQr
        : error;

  const handleLogin = async (e: React.FormEvent) => {
    e.preventDefault();
    if (busy) return;
    if (challenge) {
      await verify2fa(totp);
      setTotp("");
    } else {
      await signIn(relayUrl, email, password);
      setPassword("");
    }
  };

  const handleScanQr = async () => {
    const scanned = await scanQrCode();
    if (scanned) {
      connectPairingUrl(scanned, (target, sid) => void boot(target, sid));
    }
  };

  const handleManualConnect = (e: React.FormEvent) => {
    e.preventDefault();
    if (manualLink.trim()) {
      connectPairingUrl(manualLink, (target, sid) => void boot(target, sid));
    }
  };

  return (
    <div className="flex h-full w-full flex-col overflow-y-auto bg-background px-4 pt-[max(1.5rem,env(safe-area-inset-top))] pb-[max(1.5rem,env(safe-area-inset-bottom))] text-foreground sm:px-6">
      <div className="mx-auto flex w-full max-w-sm flex-1 flex-col justify-center gap-5 sm:max-w-md sm:gap-6">
        <div className="text-center">
          <div className="flex justify-center">
            <QueryOneWordmark suffix="remote" className="text-[24px] sm:text-[26px]" />
          </div>
          <p className="mt-2 text-xs text-muted-foreground">{copy.mobile.subtitle}</p>
        </div>

        <form
          onSubmit={(e) => void handleLogin(e)}
          className="dialog-glass space-y-4 rounded-[22px] p-4 sm:p-5"
        >
          {challenge ? (
            <>
              <div className="space-y-1">
                <h2 className="text-sm font-semibold">{copy.mobile.verify}</h2>
                <p className="text-xs text-muted-foreground">{challenge.user_email_masked}</p>
              </div>
              <div className="space-y-1.5">
                <label className="text-xs font-medium text-muted-foreground">
                  {copy.mobile.totpCode}
                </label>
                <Input
                  type="text"
                  inputMode="numeric"
                  autoComplete="one-time-code"
                  maxLength={6}
                  value={totp}
                  onChange={(e) => setTotp(e.target.value)}
                  placeholder="000000"
                  className="text-center font-mono text-lg tracking-[0.3em]"
                />
              </div>
              <div className="flex items-center gap-2 pt-1">
                <Button
                  type="button"
                  variant="outline"
                  size="pill"
                  onClick={cancel2fa}
                  disabled={busy}
                >
                  <ArrowLeftIcon className="size-3.5" />
                </Button>
                <Button
                  type="submit"
                  size="pill"
                  className="flex-1"
                  disabled={busy || totp.trim().length !== 6}
                >
                  {busy ? <Spinner className="size-3.5" /> : null}
                  <span>{copy.mobile.verify}</span>
                </Button>
              </div>
            </>
          ) : (
            <>
              <div className="space-y-1.5">
                <label className="flex items-center gap-1.5 text-xs font-medium text-muted-foreground">
                  <ServerIcon className="size-3" />
                  <span>{copy.mobile.relayUrl}</span>
                </label>
                <Input
                  type="url"
                  autoCapitalize="none"
                  autoCorrect="off"
                  value={relayUrl}
                  onChange={(e) => setRelayUrl(e.target.value)}
                  placeholder="https://remote.queryone.casa"
                  className="font-mono text-xs"
                />
              </div>
              <div className="space-y-1.5">
                <label className="text-xs font-medium text-muted-foreground">
                  {copy.mobile.email}
                </label>
                <Input
                  type="email"
                  autoCapitalize="none"
                  autoComplete="username"
                  value={email}
                  onChange={(e) => setEmail(e.target.value)}
                  placeholder="you@example.com"
                />
              </div>
              <div className="space-y-1.5">
                <label className="text-xs font-medium text-muted-foreground">
                  {copy.mobile.password}
                </label>
                <Input
                  type="password"
                  autoComplete="current-password"
                  value={password}
                  onChange={(e) => setPassword(e.target.value)}
                />
              </div>
              <Button
                type="submit"
                size="pill"
                className="w-full"
                disabled={busy || !email.trim() || !password}
              >
                {busy ? <Spinner className="size-3.5" /> : null}
                <span>{copy.mobile.signIn}</span>
              </Button>
            </>
          )}

          {errorText ? (
            <p role="alert" className="rounded-xl bg-error-surface px-3 py-2 text-xs text-error-foreground">
              {errorText}
            </p>
          ) : null}
        </form>

        {/* Direct QR / Pairing Link Section */}
        <div className="space-y-2.5">
          {hasNativeBridge() ? (
            <Button
              type="button"
              variant="outline"
              size="pill"
              className="w-full"
              onClick={() => void handleScanQr()}
            >
              <QrCodeIcon className="size-4" />
              <span>{copy.mobile.scanQr}</span>
            </Button>
          ) : null}

          {showManual ? (
            <form onSubmit={handleManualConnect} className="flex gap-2">
              <Input
                type="url"
                autoCapitalize="none"
                value={manualLink}
                onChange={(e) => setManualLink(e.target.value)}
                placeholder="https://remote.queryone.casa/m/.../#..."
                className="flex-1 font-mono text-xs"
              />
              <Button type="submit" size="sm-pill" disabled={!manualLink.trim()}>
                {copy.mobile.connectLink}
              </Button>
            </form>
          ) : (
            <button
              type="button"
              onClick={() => setShowManual(true)}
              className="mx-auto flex cursor-pointer items-center gap-1.5 text-xs text-muted-foreground hover:text-foreground"
            >
              <Link2Icon className="size-3.5" />
              <span>{copy.mobile.pasteLink}</span>
            </button>
          )}

          {directMachines.length > 0 ? (
            <button
              type="button"
              onClick={() => useMobileStore.setState({ view: "directory" })}
              className="mx-auto block cursor-pointer text-xs font-medium text-foreground underline underline-offset-4"
            >
              {copy.mobile.directMachines} ({directMachines.length})
            </button>
          ) : null}
        </div>
      </div>
    </div>
  );
}
