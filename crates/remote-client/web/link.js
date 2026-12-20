//! Pairs this device and keeps its live session with the computer.
import { ticketOf } from "./computers.js";
import { deviceName } from "./model.js";
import { AppSocket, desktop, native } from "./native.js";

// T3 packages/client-runtime/src/connection/supervisor.ts, retryDelayMs and runAttempt.
const RETRY_BASE_DELAY_MS = 1_000;
const RETRY_MAX_DELAY_MS = 300_000;
const SESSION_LOSS_RETRY_DELAY_MS = 250;
const BACKOFF_RESET_AFTER_MS = 30_000;
const CONNECTION_ESTABLISHMENT_TIMEOUT = 15_000;

function retryDelayMs(failureCount, random) {
  const ceiling = Math.min(RETRY_MAX_DELAY_MS, RETRY_BASE_DELAY_MS * 2 ** (failureCount + 1));
  return Math.round(ceiling / 2 + (ceiling / 2) * random);
}

/** A computer that reads a long conversation answers late; one that is gone, never. */
const REPLY_MS = 12_000;
const SLOW_MS = 2_500;
/** Silence for this long is asked about. */
const QUIET_MS = 10_000;
/** A phone that changes networks is back sooner than this. */
const AWAY_MS = 15_000;

function address() {
  const url = new URL("ws", location.href);
  url.protocol = url.protocol.replace("http", "ws");
  return url;
}

export class Link {
  #socket = null;
  #waiting = [];
  #probe = null;
  #late = null;
  #quiet = null;
  #slow = false;
  #on;
  #computers;
  /** The pairing link the app is trying. */
  #pending = null;
  #retry = null;
  #failures = 0;
  #established = null;
  #away = null;
  #awayMs;

  /** `on` hears open(), closed(), away(), unpaired(), expired(), slow(whether), and message(data). */
  constructor(computers, on, { awayMs = AWAY_MS } = {}) {
    this.#computers = computers;
    this.#on = on;
    this.#awayMs = awayMs;
    // A phone that slept may hold a connection that died unnoticed.
    document.addEventListener("visibilitychange", () => document.hidden || this.#wake());
    addEventListener("online", () => this.#wake());
  }

  /** Pairs the app with the computer of this link; returns whether it is one. */
  pair(ticket) {
    if (!ticketOf(ticket)?.code) return false;
    this.#pending = ticket;
    this.#found();
    this.connect();
    return true;
  }

  connect() {
    clearTimeout(this.#retry);
    this.#retry = null;
    this.#failures = 0;
    this.#dial();
  }

  #dial() {
    this.#still();
    this.#refuse();
    this.#established = null;
    const replaced = this.#socket;
    const socket = native ? new AppSocket(this.#pending ?? this.#computers.current.link) : new WebSocket(address());
    this.#socket = socket;
    replaced?.close();
    this.#probe = setTimeout(() => this.#drop(), CONNECTION_ESTABLISHMENT_TIMEOUT);
    socket.onopen = () => {
      if (this.#socket !== socket) return;
      if (!desktop) socket.send(JSON.stringify(this.#pending ? { code: ticketOf(this.#pending).code, name: deviceName(navigator.userAgent), device: this.#computers.deviceId } : { token: this.#computers.current.token }));
      this.#heard();
      this.#on.open();
    };
    socket.onmessage = (event) => this.#socket === socket && this.#hear(JSON.parse(event.data));
    socket.onclose = (event) => {
      if (this.#socket !== socket) return;
      if (event?.code === 4403) this.#hear({ type: "unpaired" });
      else this.#drop();
    };
  }

  tell(request) {
    if (this.#socket?.readyState === WebSocket.OPEN) this.#socket.send(JSON.stringify(request));
  }

  /** Resolves to the reply: done, refused or a menu. The server answers in order. */
  command(command) {
    if (this.#socket?.readyState !== WebSocket.OPEN) return Promise.resolve({ type: "refused", code: "offline" });
    return new Promise((resolve) => {
      this.#waiting.push(resolve);
      this.tell({ command });
    });
  }

  #hear(message) {
    this.#established ??= Date.now();
    this.#heard();
    this.#found();
    if (message.type === "paired") {
      this.#computers.add({ id: ticketOf(this.#pending).key, link: this.#pending, token: message.token });
      this.#pending = null;
    } else if (message.type === "computer") {
      this.#computers.told(message);
      this.#on.message(message);
    } else if (message.type === "unpaired") {
      this.#socket = null;
      this.#still();
      this.#refuse();
      // A link that no longer works leaves the pairing there was.
      if (this.#pending) {
        this.#pending = null;
        this.#on.expired();
        return;
      }
      const id = this.#computers.current?.id;
      this.#computers.forget(id);
      this.#on.unpaired(id);
    } else if (
      [
        "done",
        "refused",
        "menu",
        "project_files",
        "project_preview",
        "git_status",
        "git_diff",
        "git_commit",
        "worktree_removed",
        "checkpoints",
        "checkpoint_diff",
        "checkpoint_reverted",
        "handoff_prepared",
        "handoff_done",
      ].includes(message.type)
    ) {
      const waiter = this.#waiting.shift();
      if (waiter) {
        this.#on.reply?.(message);
        waiter(message);
      }
    }
    else this.#on.message(message);
  }

  #found() {
    clearTimeout(this.#away);
    this.#away = null;
  }

  /** Turns to another of the computers. */
  choose(id) {
    this.#computers.choose(id);
    this.#pending = null;
    this.#slow = false;
    this.#found();
    this.connect();
  }

  /** Forgets the computer on screen. */
  leave() {
    const socket = this.#socket;
    this.#socket = null;
    this.#pending = null;
    clearTimeout(this.#retry);
    this.#retry = null;
    this.#still();
    this.#found();
    this.#refuse();
    this.#computers.forget(this.#computers.current?.id);
    socket?.close();
  }

  /** What was asked of a connection that is gone. */
  #refuse() {
    for (const resolve of this.#waiting.splice(0)) resolve({ type: "refused", code: "offline" });
  }

  #still() {
    for (const timer of [this.#probe, this.#late, this.#quiet]) clearTimeout(timer);
  }

  /** The computer answers: asks again once it has been silent for a while. */
  #heard() {
    this.#still();
    this.#quiet = setTimeout(() => (document.hidden ? this.#heard() : this.#check()), QUIET_MS);
    if (this.#slow) this.#on.slow((this.#slow = false));
  }

  #drop() {
    const socket = this.#socket;
    if (!socket) return;
    this.#still();
    this.#slow = false;
    this.#socket = null;
    // Tauri can deliver onclose synchronously, so detach before closing the transport.
    if (socket.readyState < 2) socket.close();
    this.#refuse();
    this.#on.closed();
    this.#away ??= setTimeout(() => this.#on.away(), this.#awayMs);
    const established = this.#established !== null;
    if (established && Date.now() - this.#established >= BACKOFF_RESET_AFTER_MS) this.#failures = 0;
    const delay = established && !this.#failures
      ? Math.round(SESSION_LOSS_RETRY_DELAY_MS * (0.5 + Math.random() / 2))
      : retryDelayMs(this.#failures, Math.random());
    this.#failures++;
    this.#retry = setTimeout(() => {
      this.#retry = null;
      this.#dial();
    }, delay);
  }

  #wake() {
    // Only an interrupted connection has a retry. Never reopen an unpaired computer.
    if (this.#retry !== null) this.connect();
    else this.#check();
  }

  #check() {
    if (this.#socket?.readyState !== WebSocket.OPEN) return;
    this.tell("overview");
    this.#still();
    this.#late = setTimeout(() => this.#on.slow((this.#slow = true)), SLOW_MS);
    this.#probe = setTimeout(() => this.#drop(), REPLY_MS);
  }
}
