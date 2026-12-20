//! Handles browser pairing (`api/pair`), relay-safe URL resolution, and WebSocket keepalive + reconnect.
import type { CommandReply } from "~/lib/protocol";
import { deviceName } from "~/lib/utils";

const RETRY_MIN_MS = 1_000;
const RETRY_MAX_MS = 15_000;
const QUIET_MS = 10_000;
const SLOW_MS = 2_500;
const REPLY_MS = 12_000;

const TOKEN_STORAGE_PREFIX = "cursor-byok-remote-token:";
const DEVICE_ID_KEY = "cursor-byok-remote-device-id";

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
  "checkpoint_reverted",
  "handoff_prepared",
  "handoff_done",
  "project_files",
  "project_preview",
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

export function resolveUrl(relative: string, loc: Pick<Location, "href"> = window.location): string {
  return new URL(relative, baseHref(loc)).toString();
}

export function browserId(loc: Pick<Location, "host" | "pathname"> = window.location): string {
  const path = (loc.pathname || "/").replace(/\/+$/, "");
  return path ? loc.host + path : loc.host;
}

export function isDesktopEmbed(loc: Pick<Location, "pathname"> = window.location): boolean {
  return loc.pathname === "/__byok-api__/api/remote/agent/index.html";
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

function getOrCreateDeviceId(): string {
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

export function writeStoredToken(id: string, token: string | null) {
  try {
    if (token) localStorage.setItem(TOKEN_STORAGE_PREFIX + id, token);
    else localStorage.removeItem(TOKEN_STORAGE_PREFIX + id);
  } catch {
    // Ignore storage errors in private browsing.
  }
}

export type PairResult =
  | { status: "paired"; token: string; id: string }
  | { status: "expired" }
  | { status: "unpaired" };

/** Exchanges the `#code` hash (or auto-pairs on authenticated `remote.queryone.casa` / desktop loopback). */
export async function pairBrowser(): Promise<PairResult> {
  const id = browserId();
  if (isDesktopEmbed()) {
    return { status: "paired", token: "", id };
  }
  const code = window.location.hash.slice(1);
  const pairUrl = resolveUrl("api/pair");
  const device = getOrCreateDeviceId();
  const name = deviceName(navigator.userAgent);

  if (code) {
    try {
      window.history.replaceState(null, "", window.location.pathname + window.location.search);
    } catch {
      // Ignore history restrictions.
    }
    const resp = await fetch(pairUrl, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ code, name, device }),
    }).catch(() => null);
    if (resp?.ok) {
      const data = (await resp.json()) as { token?: string };
      if (data.token) {
        writeStoredToken(id, data.token);
        return { status: "paired", token: data.token, id };
      }
    }
    const existing = readStoredToken(id);
    if (existing) return { status: "paired", token: existing, id };
    return { status: "expired" };
  }

  const existing = readStoredToken(id);
  if (existing) {
    return { status: "paired", token: existing, id };
  }

  const resp = await fetch(pairUrl, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ code: "", name, device }),
  }).catch(() => null);
  if (resp?.ok) {
    const data = (await resp.json()) as { token?: string };
    if (data.token) {
      writeStoredToken(id, data.token);
      return { status: "paired", token: data.token, id };
    }
  }
  return { status: "unpaired" };
}

export interface RemoteLinkCallbacks {
  onOpen: () => void;
  onClose: () => void;
  onSlow: (slow: boolean) => void;
  onUnpaired: () => void;
  onMessage: (msg: Record<string, unknown>) => void;
}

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
  private token: string;
  private id: string;
  private cb: RemoteLinkCallbacks;

  constructor(id: string, token: string, cb: RemoteLinkCallbacks) {
    this.id = id;
    this.token = token;
    this.cb = cb;
    window.addEventListener("online", this.handleWake);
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

    const wsUrl = new URL("ws", baseHref());
    wsUrl.protocol = wsUrl.protocol.replace("http", "ws");
    const prev = this.socket;
    const ws = new WebSocket(wsUrl.toString());
    this.socket = ws;
    prev?.close();

    ws.onopen = () => {
      if (this.socket !== ws) return;
      if (!isDesktopEmbed()) {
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

    ws.onclose = () => {
      if (this.socket !== ws) return;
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
    document.removeEventListener("visibilitychange", this.handleVisibility);
    this.clearRetry();
    this.clearTimers();
    this.refusePending();
    const ws = this.socket;
    this.socket = null;
    ws?.close();
  }

  private handleMessage(msg: Record<string, unknown>) {
    this.retryMs = RETRY_MIN_MS;
    this.markHeard();

    const type = String(msg.type ?? "");
    if (type === "pong") return;

    if (type === "unpaired") {
      writeStoredToken(this.id, null);
      this.socket = null;
      this.clearTimers();
      this.refusePending();
      this.cb.onUnpaired();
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
    this.tell("ping");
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
