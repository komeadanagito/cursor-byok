//! Resumes and watches the local host request without letting a stale poll replace a decision.
import { useEffect, useRef, useState } from "react";
import { api, type RemoteHostRequest } from "../../shared/api";
import { currentHostRequest, isActiveHostRequestStatus, sameHostRequest } from "./hostRequest";

type Target = Pick<RemoteHostRequest, "server_url" | "email">;
type Failure = "load" | "create" | "cancel" | "changed";

export function useHostRequest(enabled: boolean) {
  const [request, setRequest] = useState<RemoteHostRequest | null>(null);
  const [error, setError] = useState<Failure | null>(null);
  const [busy, setBusy] = useState(false);
  const [resume, setResume] = useState(true);
  const [revision, setRevision] = useState(0);
  const version = useRef(0);
  const active = request && isActiveHostRequestStatus(request.status);

  useEffect(() => {
    if (!enabled || busy || (request ? !active : !resume)) return;
    const generation = version.current;
    let pending = false;
    const read = async () => {
      if (pending || document.hidden) return;
      pending = true;
      try {
        const result = await api.remoteHostRequest();
        if (generation !== version.current) return;
        const next = currentHostRequest(result.request, Date.now());
        if (!request && result.request && !next) {
          setError("load");
          return;
        }
        if (!request) setResume(false);
        // T3 HostEnrollment.updateHostRequestIfCurrent pins a poll to the request it observed.
        if (request && (!next || !sameHostRequest(request, next))) {
          setRequest(null);
          setError("changed");
          return;
        }
        if (request || (next && isActiveHostRequestStatus(next.status))) setRequest(next);
        setError(previous => previous === "load" ? null : previous);
      } catch {
        if (generation === version.current) setError("load");
      } finally {
        pending = false;
      }
    };
    if (!request || revision) void read();
    const poll = active ? window.setInterval(read, 2500) : undefined;
    window.addEventListener("focus", read);
    document.addEventListener("visibilitychange", read);
    return () => {
      version.current++;
      clearInterval(poll);
      window.removeEventListener("focus", read);
      document.removeEventListener("visibilitychange", read);
    };
  }, [enabled, busy, resume, active, request?.request_id, revision]);

  // The matching code must disappear at the deadline even when the relay is offline.
  useEffect(() => {
    if (!request || !active) return;
    const expire = () => setRequest(previous => currentHostRequest(previous, Date.now()));
    const timer = window.setTimeout(expire, Math.max(0, request.expires_at_ms - Date.now()));
    document.addEventListener("visibilitychange", expire);
    return () => {
      clearTimeout(timer);
      document.removeEventListener("visibilitychange", expire);
    };
  }, [active, request?.expires_at_ms]);

  const change = async (target: Target | null) => {
    if (!enabled || busy || (!target && !request)) return;
    version.current++;
    // Automatic recovery is only for the initial read. A failed submission must
    // never pick up a different window's request on the next focus event.
    setResume(false);
    setBusy(true);
    setError(null);
    try {
      if (target) {
        const { request: created } = await api.createRemoteHostRequest(target);
        const next = currentHostRequest(created, Date.now(), target.server_url);
        if (next) setRequest(next);
        else setError("create");
      } else if (request) {
        const { request: cancelled } = await api.cancelRemoteHostRequest(request.request_id);
        const next = currentHostRequest(cancelled, Date.now());
        if (cancelled && (!next || !sameHostRequest(request, next))) {
          setRequest(null);
          setError("changed");
        } else {
          setRequest(next ?? { ...request, status: "cancelled", code: "" });
        }
      }
    } catch {
      setError(target ? "create" : "cancel");
    } finally {
      setBusy(false);
    }
  };

  const reset = () => {
    setRequest(null);
    if (!resume) setError(null);
  };
  return {
    request, busy, reset,
    error: request && !active ? null : error,
    create: (target: Target) => change(target),
    cancel: () => change(null),
    retry: () => setRevision(n => n + 1),
  };
}
