//! Handles browser and mobile pairing (`api/pair`), relay-safe URL resolution, 4403 revocation, and WS keepalive.
import type { CommandReply } from "~/lib/protocol";
import { deviceName } from "~/lib/utils";
import { secureGet, secureRemove, secureSet } from "~/transport/runtime";

const RETRY_MIN_MS = 1_000;
const RETRY_MAX_MS = 15_000;
const QUIET_MS = 10_000;
const SLOW_MS = 2_500;
const REPLY_MS = 12_000;

/** Server `Request` enum only accepts `"overview"` (not `"ping"`) as a keepalive probe. */
export const KEEPALIVE_REQUEST = "overview";

const TOKEN_STORAGE_PREFIX = "cursor-byok-remote-token:";
const APPROVAL_STORAGE_PREFIX = "queryone:approval:";
const DEVICE_ID_KEY = "cursor-byok-remote-device-id";

export type ConnectionTarget =
  | { mode: "window" }
  | {
      mode: "mobile";
      relayUrl: string;
      machineId: string;
      pairingCode?: string;
      accountBearer?: string;
    };

const COMMAND_REPLY_TYPES = new Set([
  "done",
  "refused",
  "menu",
  "git_status",
  "git_diff",
  "git_commit",
  "worktree_removed",
  "checkpoints",
  "checkpoint_diff",
  "comments",
  "checkpoint_reverted",
  "handoff_prepared",
  "handoff_done",
  "directories",
  "project_files",
  "project_preview",
  "image_preview",
]);

/** Ensures paths like `/m/id` or `/preview` resolve relative API/WS URLs under `/m/id/` or `/preview/`. */
export function baseHref(loc: Pick<Location, "href"> = window.location): string {
  const url = new URL(loc.href);
  if (!url.pathname.endsWith("/") && !url.pathname.endsWith(".html")) {
    url.pathname += "/";
  }
  url.search = "";
  url.hash = "";
  return url.toString();
}

export function targetBaseHref(
  target: ConnectionTarget = { mode: "window" },
  loc: Pick<Location, "href"> = window.location,
): string {
  if (target.mode === "mobile") {
    const cleanOrigin = target.relayUrl.replace(/\/+$/, "");
    return `${cleanOrigin}/mobile/m/${target.machineId}/`;
  }
  return baseHref(loc);
}

export function resolveUrl(
  relative: string,
  loc: Pick<Location, "href"> = window.location,
  target: ConnectionTarget = { mode: "window" },
): string {
  return new URL(relative, targetBaseHref(target, loc)).toString();
}

export function browserId(
  loc: Pick<Location, "host" | "pathname"> = window.location,
  target: ConnectionTarget = { mode: "window" },
): string {
  if (target.mode === "mobile") {
    const host = new URL(target.relayUrl).host;
    return `${host}/m/${target.machineId}`;
  }
  const path = (loc.pathname || "/").replace(/\/+$/, "");
  return path ? loc.host + path : loc.host;
}

export function isDesktopEmbed(loc: Pick<Location, "pathname"> = window.location): boolean {
  return loc.pathname === "/__byok-api__/api/remote/agent/index.html";
}

export function sideWorkspace(): string | undefined {
  if (typeof window === "undefined" || !isDesktopEmbed()) return;
  return window.frameElement?.getAttribute("data-side-workspace") || undefined;
}

export function isRelayMount(loc: Pick<Location, "pathname"> = window.location): boolean {
  return /^\/(m\/[^/]+|preview)(\/|$)/.test(loc.pathname || "/");
}

/** Triggers the desktop Tauri native folder picker when embedded in AgentPage.tsx. */
export function pickDesktopProjectFolder(onPicked: (path: string) => void): boolean {
  if (!isDesktopEmbed()) return false;
  const host = window.frameElement;
  if (!host) return false;
  host.dispatchEvent(new CustomEvent("choose-project", { detail: onPicked }));
  return true;
}

export function getOrCreateDeviceId(): string {
  try {
    const existing = localStorage.getItem(DEVICE_ID_KEY);
    if (existing) return existing;
    const generated =
      typeof crypto !== "undefined" && typeof crypto.randomUUID === "function"
        ? crypto.randomUUID()
        : `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
    localStorage.setItem(DEVICE_ID_KEY, generated);
    return generated;
  } catch {
    return "web-ephemeral";
  }
}

export function readStoredToken(id: string): string | null {
  try {
    return localStorage.getItem(TOKEN_STORAGE_PREFIX + id);
  } catch {
    return null;
  }
}

export async function readStoredTokenAsync(id: string): Promise<string | null> {
  const sync = readStoredToken(id);
  if (sync) return sync;
  const restored = await secureGet(TOKEN_STORAGE_PREFIX + id);
  if (restored) {
    try {
      localStorage.setItem(TOKEN_STORAGE_PREFIX + id, restored);
    } catch {
      // Ignore storage errors.
    }
  }
  return restored;
}

export function writeStoredToken(id: string, token: string | null) {
  const key = TOKEN_STORAGE_PREFIX + id;
  if (token) {
    void secureSet(key, token);
  } else {
    void secureRemove(key);
  }
}

export interface ApprovalTicket {
  claim: string;
  code: string;
  expires_at_ms: number;
}

export type PairResult =
  | { status: "paired"; token: string; id: string }
  | { status: "waiting"; ticket: ApprovalTicket; id: string }
  | { status: "denied" }
  | { status: "limited" }
  | { status: "expired" }
  | { status: "relay_unsupported" }
  | { status: "unpaired" };

function readPendingApproval(id: string): ApprovalTicket | null {
  try {
    const raw = sessionStorage.getItem(APPROVAL_STORAGE_PREFIX + id);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Partial<ApprovalTicket>;
    if (
      typeof parsed.claim === "string" &&
      typeof parsed.code === "string" &&
      typeof parsed.expires_at_ms === "number" &&
      parsed.expires_at_ms > Date.now()
    ) {
      return { claim: parsed.claim, code: parsed.code, expires_at_ms: parsed.expires_at_ms };
    }
    sessionStorage.removeItem(APPROVAL_STORAGE_PREFIX + id);
  } catch {
    // Ignore storage errors in private browsing.
  }
  return null;
}

function writePendingApproval(id: string, ticket: ApprovalTicket | null) {
  try {
    if (ticket) sessionStorage.setItem(APPROVAL_STORAGE_PREFIX + id, JSON.stringify(ticket));
    else sessionStorage.removeItem(APPROVAL_STORAGE_PREFIX + id);
  } catch {
    // Ignore storage errors.
  }
}

async function postPair(
  payload: Record<string, unknown>,
  target: ConnectionTarget,
): Promise<Response | null> {
  const headers: Record<string, string> = { "content-type": "application/json" };
  if (target.mode === "mobile" && target.accountBearer) {
    headers.authorization = `Bearer ${target.accountBearer}`;
  }
  return fetch(resolveUrl("api/pair", window.location, target), {
    method: "POST",
    headers,
    body: JSON.stringify(payload),
    cache: "no-store",
  }).catch(() => null);
}

/** Exchanges a pairing code, resumes a pending desktop approval, or requests a new approval ticket. */
export async function pairBrowser(
  target: ConnectionTarget = { mode: "window" },
): Promise<PairResult> {
  const id = browserId(window.location, target);
  if (target.mode === "window" && isDesktopEmbed()) {
    return { status: "paired", token: "", id };
  }
  const code =
    target.mode === "mobile" ? (target.pairingCode ?? "") : window.location.hash.slice(1);
  const device = getOrCreateDeviceId();
  const name = deviceName(navigator.userAgent);

  if (code) {
    if (target.mode === "window") {
      try {
        window.history.replaceState(null, "", window.location.pathname + window.location.search);
      } catch {
        // Ignore history restrictions.
      }
    }
    const resp = await postPair({ code, name, device }, target);
    if (resp?.ok) {
      const data = (await resp.json().catch(() => null)) as { token?: string } | null;
      if (data?.token) {
        writePendingApproval(id, null);
        writeStoredToken(id, data.token);
        return { status: "paired", token: data.token, id };
      }
    }
    const existing = await readStoredTokenAsync(id);
    if (existing) return { status: "paired", token: existing, id };
    if (target.mode === "mobile" && (!resp || resp.status === 404)) {
      return { status: "relay_unsupported" };
    }
    return { status: "expired" };
  }

  const existing = await readStoredTokenAsync(id);
  if (existing) {
    return { status: "paired", token: existing, id };
  }

  const pending = readPendingApproval(id);
  if (pending) {
    return { status: "waiting", ticket: pending, id };
  }

  const resp = await postPair({ code: "", name, device }, target);
  if (!resp) return { status: "unpaired" };
  if (resp.status === 429) return { status: "limited" };
  if (resp.status === 403 || resp.status === 401) return { status: "denied" };
  if (resp.status === 202) {
    const data = (await resp.json().catch(() => null)) as Partial<ApprovalTicket> | null;
    if (
      data &&
      typeof data.claim === "string" &&
      typeof data.code === "string" &&
      typeof data.expires_at_ms === "number"
    ) {
      const ticket: ApprovalTicket = {
        claim: data.claim,
        code: data.code,
        expires_at_ms: data.expires_at_ms,
      };
      writePendingApproval(id, ticket);
      return { status: "waiting", ticket, id };
    }
  }
  if (resp.ok) {
    const data = (await resp.json().catch(() => null)) as { token?: string } | null;
    if (data?.token) {
      writePendingApproval(id, null);
      writeStoredToken(id, data.token);
      return { status: "paired", token: data.token, id };
    }
  }
  return { status: "unpaired" };
}

/** Polls desktop approval status for a pending `api/pair` claim. */
export async function pollApproval(
  id: string,
  ticket: ApprovalTicket,
  target: ConnectionTarget = { mode: "window" },
): Promise<PairResult> {
  if (ticket.expires_at_ms <= Date.now()) {
    writePendingApproval(id, null);
    return { status: "expired" };
  }
  const resp = await postPair({ claim: ticket.claim }, target);
  if (!resp || resp.status >= 500) {
    return { status: "waiting", ticket, id };
  }
  if (resp.status === 202) {
    return { status: "waiting", ticket, id };
  }
  writePendingApproval(id, null);
  if (resp.status === 403) return { status: "denied" };
  if (!resp.ok) return { status: "expired" };
  const data = (await resp.json().catch(() => null)) as { token?: string } | null;
  if (data?.token) {
    writeStoredToken(id, data.token);
    return { status: "paired", token: data.token, id };
  }
  return { status: "expired" };
}

/** Cancels a pending desktop approval claim and clears local state. */
export async function cancelApproval(
  id: string,
  ticket: ApprovalTicket | null,
  target: ConnectionTarget = { mode: "window" },
): Promise<void> {
  writePendingApproval(id, null);
  if (ticket?.claim) {
    await postPair({ claim: ticket.claim, cancel: true }, target);
  }
}

export interface RemoteLinkCallbacks {
  onOpen: () => void;
  onClose: () => void;
  onSlow: (slow: boolean) => void;
  onUnpaired: () => void;
  onMessage: (msg: Record<string, unknown>) => void;
}

/** Close code sent by queryone-remote-relay when a host was permanently unlinked or revoked. */
export const WS_CLOSE_UNLINKED = 4403;

export class RemoteLink {
  private socket: WebSocket | null = null;
  private waiting: ((reply: CommandReply) => void)[] = [];
  private quietTimer: number | null = null;
  private lateTimer: number | null = null;
  private probeTimer: number | null = null;
  private retryTimer: number | null = null;
  private retryMs = RETRY_MIN_MS;
  private slow = false;
  private closed = false;
  readonly token: string;
  readonly id: string;
  readonly target: ConnectionTarget;
  private cb: RemoteLinkCallbacks;

  constructor(
    id: string,
    token: string,
    cb: RemoteLinkCallbacks,
    target: ConnectionTarget = { mode: "window" },
  ) {
    this.id = id;
    this.token = token;
    this.cb = cb;
    this.target = target;
    window.addEventListener("online", this.handleWake);
    window.addEventListener("focus", this.handleWake);
    document.addEventListener("visibilitychange", this.handleVisibility);
  }

  private handleVisibility = () => {
    if (!document.hidden) this.handleWake();
  };

  private handleWake = () => {
    if (this.closed) return;
    this.retryMs = RETRY_MIN_MS;
    if (!this.socket || this.socket.readyState !== WebSocket.OPEN) {
      this.connect();
      return;
    }
    this.sendPing();
  };

  connect() {
    if (this.closed) return;
    this.clearRetry();
    this.clearTimers();
    this.refusePending();

    const wsUrl = new URL("ws", targetBaseHref(this.target));
    wsUrl.protocol = wsUrl.protocol.replace("http", "ws");
    const prev = this.socket;
    const ws = new WebSocket(wsUrl.toString());
    this.socket = ws;
    prev?.close();

    ws.onopen = () => {
      if (this.socket !== ws) return;
      if (this.target.mode === "mobile" || !isDesktopEmbed()) {
        ws.send(JSON.stringify({ token: this.token }));
      }
      this.markHeard();
      this.cb.onOpen();
    };

    ws.onmessage = (ev) => {
      if (this.socket !== ws) return;
      try {
        const msg = JSON.parse(String(ev.data)) as Record<string, unknown>;
        this.handleMessage(msg);
      } catch {
        // Ignore malformed frames.
      }
    };

    ws.onclose = (ev) => {
      if (this.socket !== ws) return;
      if (ev.code === WS_CLOSE_UNLINKED) {
        this.handleRevoked();
        return;
      }
      this.handleDrop();
    };
  }

  tell(payload: unknown) {
    if (this.socket?.readyState === WebSocket.OPEN) {
      this.socket.send(JSON.stringify(payload));
    }
  }

  command(command: Record<string, unknown>): Promise<CommandReply> {
    if (this.socket?.readyState !== WebSocket.OPEN) {
      return Promise.resolve({ type: "refused", code: "offline" });
    }
    return new Promise((resolve) => {
      this.waiting.push(resolve);
      this.tell({ command });
    });
  }

  unpairAndClose() {
    writeStoredToken(this.id, null);
    this.destroy();
  }

  destroy() {
    this.closed = true;
    window.removeEventListener("online", this.handleWake);
    window.removeEventListener("focus", this.handleWake);
    document.removeEventListener("visibilitychange", this.handleVisibility);
    this.clearRetry();
    this.clearTimers();
    this.refusePending();
    const ws = this.socket;
    this.socket = null;
    ws?.close();
  }

  private handleRevoked() {
    writeStoredToken(this.id, null);
    this.destroy();
    this.cb.onUnpaired();
  }

  private handleMessage(msg: Record<string, unknown>) {
    this.retryMs = RETRY_MIN_MS;
    this.markHeard();

    const type = String(msg.type ?? "");
    if (type === "pong") return;

    if (type === "unpaired") {
      this.handleRevoked();
      return;
    }

    if (COMMAND_REPLY_TYPES.has(type)) {
      this.waiting.shift()?.(msg as unknown as CommandReply);
      return;
    }

    this.cb.onMessage(msg);
  }

  private handleDrop() {
    this.clearTimers();
    if (this.slow) {
      this.slow = false;
      this.cb.onSlow(false);
    }
    this.socket = null;
    this.refusePending();
    this.cb.onClose();
    if (this.closed) return;
    const delay = this.retryMs;
    this.retryMs = Math.min(this.retryMs * 2, RETRY_MAX_MS);
    this.retryTimer = window.setTimeout(() => {
      if (!this.socket && !this.closed) this.connect();
    }, delay);
  }

  private markHeard() {
    this.clearTimers();
    if (this.slow) {
      this.slow = false;
      this.cb.onSlow(false);
    }
    this.quietTimer = window.setTimeout(() => {
      if (document.hidden) this.markHeard();
      else this.sendPing();
    }, QUIET_MS);
  }

  private sendPing() {
    if (this.socket?.readyState !== WebSocket.OPEN) return;
    // Server `enum Request` only recognizes `"overview"` (no `"ping"` variant);
    // sending `"overview"` both probes liveness and refreshes sidebar state.
    this.tell(KEEPALIVE_REQUEST);
    this.clearTimers();
    this.lateTimer = window.setTimeout(() => {
      this.slow = true;
      this.cb.onSlow(true);
    }, SLOW_MS);
    this.probeTimer = window.setTimeout(() => {
      this.socket?.close();
      this.handleDrop();
    }, REPLY_MS);
  }

  private clearTimers() {
    if (this.quietTimer !== null) window.clearTimeout(this.quietTimer);
    if (this.lateTimer !== null) window.clearTimeout(this.lateTimer);
    if (this.probeTimer !== null) window.clearTimeout(this.probeTimer);
    this.quietTimer = null;
    this.lateTimer = null;
    this.probeTimer = null;
  }

  private clearRetry() {
    if (this.retryTimer !== null) window.clearTimeout(this.retryTimer);
    this.retryTimer = null;
  }

  private refusePending() {
    for (const resolve of this.waiting.splice(0)) {
      resolve({ type: "refused", code: "offline" });
    }
  }
}
