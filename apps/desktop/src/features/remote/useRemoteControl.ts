//! Keeps the access snapshot current without letting a late refresh undo a device decision.
import { useCallback, useEffect, useRef, useState } from "react";
import { api, type PairingLink, type RemoteStatus } from "../../shared/api";
import { useMessage } from "../../shared/ui/message";
import { activePairing, canPair, canPairLan } from "./remoteAccess";

export type UpdateRemote = (action: () => Promise<RemoteStatus>) => Promise<boolean>;

export function useRemoteControl() {
  const [status, setStatus] = useState<RemoteStatus | null>(null);
  const [credential, setCredential] = useState<PairingLink | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const version = useRef(0);
  const mounted = useRef(false);
  const pending = useRef(false);
  const queued = useRef(false);
  const mutating = useRef(false);
  const timer = useRef<number | undefined>(undefined);
  const message = useMessage();

  const apply = useCallback((next: RemoteStatus) => {
    setError("");
    setStatus(next);
    setCredential(known => activePairing(next, known, Date.now())?.web ? known : null);
  }, []);

  // Background reads must stay non-blocking so automatic status refreshes never
  // disable an open confirmation dialog or swallow an in-progress click.
  const refresh = useCallback(() => {
    const run = async () => {
      clearTimeout(timer.current);
      if (!mounted.current || document.hidden) return;
      if (pending.current || mutating.current) {
        queued.current = true;
        return;
      }
      const generation = version.current;
      pending.current = true;
      queued.current = false;
      try {
        const next = await api.remote();
        if (mounted.current && version.current === generation) apply(next);
      } catch (cause) {
        if (mounted.current && version.current === generation) {
          setError(cause instanceof Error ? cause.message : String(cause));
        }
      } finally {
        pending.current = false;
        if (mounted.current && version.current === generation && !document.hidden && !mutating.current) {
          if (queued.current) {
            queued.current = false;
            void run();
          } else {
            timer.current = window.setTimeout(() => void run(), 3000);
          }
        }
      }
    };
    void run();
  }, [apply]);

  // CloudEnvironmentConnectRows pauses discovery while hidden and refreshes on return.
  useEffect(() => {
    mounted.current = true;
    const onResume = () => {
      if (document.hidden) clearTimeout(timer.current);
      else refresh();
    };
    refresh();
    window.addEventListener("focus", onResume);
    document.addEventListener("visibilitychange", onResume);
    return () => {
      mounted.current = false;
      version.current++;
      queued.current = false;
      clearTimeout(timer.current);
      window.removeEventListener("focus", onResume);
      document.removeEventListener("visibilitychange", onResume);
    };
  }, [refresh]);

  // Expiry still applies when the next request fails or the tab has been asleep.
  useEffect(() => {
    if (!status) return;
    const { pairing, approvals } = status;
    if (!pairing && !approvals.length) return;
    const deadline = Math.min(pairing?.expires_at_ms ?? Infinity, ...approvals.map(a => a.expires_at_ms));
    const timeout = window.setTimeout(() => {
      const now = Date.now();
      setCredential(current => current && current.expires_at_ms > now ? current : null);
      setStatus(current => current && ({
        ...current,
        pairing: current.pairing && current.pairing.expires_at_ms > now ? current.pairing : null,
        approvals: current.approvals.filter(request => request.expires_at_ms > now),
      }));
    }, Math.max(0, deadline - Date.now()));
    return () => clearTimeout(timeout);
  }, [status]);

  const update: UpdateRemote = useCallback(async (action) => {
    if (mutating.current) return false;
    mutating.current = true;
    const generation = ++version.current;
    queued.current = false;
    clearTimeout(timer.current);
    setBusy(true);
    try {
      const next = await action();
      if (mounted.current && version.current === generation) apply(next);
      return true;
    } catch (cause) {
      if (mounted.current && version.current === generation) {
        message(cause instanceof Error ? cause.message : String(cause));
      }
      return false;
    } finally {
      mutating.current = false;
      if (mounted.current) setBusy(false);
      if (mounted.current && version.current === generation && !document.hidden) {
        if (queued.current) {
          queued.current = false;
          refresh();
        } else {
          timer.current = window.setTimeout(refresh, 3000);
        }
      }
    }
  }, [apply, message, refresh]);

  const pair = async (lan = false) => {
    if (!status || !(lan ? canPairLan(status) : canPair(status))) return false;
    return update(async () => {
      const link = await (lan ? api.pairLan() : api.pairRemote());
      setCredential(link);
      return {
        ...status,
        lan_url: lan ? new URL(link.web.link).origin : status.lan_url,
        pairing: { id: link.id, expires_at_ms: link.expires_at_ms },
      };
    });
  };

  return { status, error, busy, update, refresh, pair, credential };
}
