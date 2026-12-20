//! Exchanges a QR grant or a desktop approval for a browser session on one computer.
import { deviceName } from "./model.js";

export function directoryOf(pathname) {
  return /^\/m\/[\w-]+\/$/.test(pathname) ? "/" : null;
}

export function browserMachine({ host, pathname }) {
  return pathname && pathname !== "/" ? host + pathname : host;
}

const send = (data) => fetch("api/pair", {
  method: "POST",
  headers: { "content-type": "application/json" },
  body: JSON.stringify(data),
  redirect: "error",
  cache: "no-store",
  signal: AbortSignal.timeout(12_000),
}).catch(() => null);

export class BrowserPairing {
  #computers;
  #id;
  #tab;
  #key;
  #pending = null;
  #generation = 0;

  constructor(computers, id, tab) {
    this.#computers = computers;
    this.#id = id;
    this.#tab = tab;
    this.#key = "queryone:approval:" + id;
    try {
      const pending = JSON.parse(tab.getItem(this.#key));
      if (pending?.claim && pending.expires_at_ms > Date.now()) this.#pending = pending;
    } catch {
      // Storage can be unavailable in a private tab; the live request still works.
    }
  }

  get pending() { return this.#pending; }

  #keep(value) {
    this.#pending = value;
    try {
      if (value) this.#tab.setItem(this.#key, JSON.stringify(value));
      else this.#tab.removeItem(this.#key);
    } catch { /* Remain usable without tab persistence. */ }
  }

  async open(code) {
    const existing = this.#computers.list.find(({ id }) => id === this.#id);
    if (code) {
      this.cancel();
      const result = await this.#exchange({ code, ...this.#client() });
      if (!existing || result === "paired") return result;
    }
    if (existing) {
      this.#computers.choose(this.#id);
      return "paired";
    }
    return this.pending ? "waiting" : "unpaired";
  }

  #client() {
    return { name: deviceName(navigator.userAgent), device: this.#computers.deviceId };
  }

  request() {
    return this.#exchange({ code: "", ...this.#client() });
  }

  poll() {
    const ticket = this.pending;
    if (!ticket || ticket.expires_at_ms <= Date.now()) {
      this.#keep(null);
      return "expired";
    }
    return this.#exchange({ claim: ticket.claim });
  }

  cancel() {
    this.#generation++;
    if (this.pending) void send({ claim: this.pending.claim, cancel: true });
    this.#keep(null);
  }

  async #exchange(payload) {
    const generation = ++this.#generation;
    const response = await send(payload);
    const data = response?.ok ? await response.json().catch(() => null) : null;
    // A cancelled or replaced approval must not attach a late session to this tab.
    if (generation !== this.#generation) return "cancelled";
    if (!response || response.status >= 500) return "offline";
    if (response.status === 429) return "limited";
    if (response.status === 202) {
      if (data?.claim && typeof data.code === "string" && Number.isFinite(data.expires_at_ms)) this.#keep(data);
      return this.pending ? "waiting" : "offline";
    }
    this.#keep(null);
    if (response.status === 403) return "denied";
    if (!response.ok) return "expired";
    if (typeof data?.token !== "string" || !data.token.trim()) return "offline";
    this.#computers.add({ id: this.#id, link: null, token: data.token });
    return "paired";
  }
}
