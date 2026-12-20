//! Keeps the paired browser's activity choices and notification targets local to this computer.
import { copy } from "./copy.js";

const phases = new Set(["waiting_for_approval", "waiting_for_input", "completed", "failed"]);

export class AgentNotifications {
  #key;
  #browser;
  #worker;
  #targets = new Map();
  #open;
  #epoch = 0;
  #wanted = false;
  needed = false;
  busy = false;
  error = false;

  constructor(machine, open, browser = globalThis) {
    this.#key = "queryone:alerts:" + machine;
    this.#open = open;
    this.#browser = browser;
    if (!this.available) return;
    try {
      const setting = browser.localStorage.getItem(this.#key);
      this.needed = setting === "needed";
      this.#wanted = this.needed || setting === "all";
    } catch { /* The choice can still live for this tab. */ }
    browser.navigator.serviceWorker.addEventListener("message", ({ source, data }) => {
      if (!this.#worker || source !== this.#worker || !this.#targets.has(data?.token)) return;
      const session = this.#targets.get(data.token);
      this.#targets.delete(data.token);
      if (data.type === "open" && this.enabled) this.#open(session);
      if (data.type === "error") this.error = true;
    });
  }

  get available() {
    return Boolean(this.#browser.Notification?.requestPermission && this.#browser.navigator?.serviceWorker?.register);
  }

  get denied() { return this.#browser.Notification?.permission === "denied"; }
  get enabled() { return this.#wanted && this.#browser.Notification?.permission === "granted"; }

  async #register() {
    const service = this.#browser.navigator.serviceWorker;
    const registration = await service.register("activity-worker.js", { scope: "./" });
    return registration.active ?? (await service.ready).active;
  }

  async enable(on) {
    if (!on) return this.clear(true);
    if (this.busy || !this.available || this.denied) return;
    const epoch = this.#epoch;
    this.busy = true;
    this.error = false;
    try {
      const api = this.#browser.Notification;
      if (api.permission !== "granted" && await api.requestPermission() !== "granted") return;
      if (this.#epoch !== epoch) return;
      const worker = await this.#register();
      if (this.#epoch !== epoch) return;
      this.#worker = worker;
      this.#wanted = true;
      this.onlyNeeded(this.needed);
    } catch {
      if (this.#epoch === epoch) this.error = true;
    } finally {
      if (this.#epoch === epoch) this.busy = false;
    }
  }

  // T3 registrationPayload always allows failure and attention. Only completion is optional.
  onlyNeeded(value) {
    this.needed = value;
    if (!this.enabled) return;
    try { this.#browser.localStorage.setItem(this.#key, value ? "needed" : "all"); }
    catch { /* Storage may be unavailable. */ }
  }

  async notify(rows) {
    if (!rows?.length || !this.enabled || !this.#browser.document.hidden) return;
    const epoch = this.#epoch;
    try {
      if (this.#worker?.state === "redundant") {
        this.#worker = null;
        this.#targets.clear();
      }
      const worker = this.#worker ?? await this.#register();
      if (this.#epoch !== epoch || !this.enabled || !this.#browser.document.hidden) return;
      this.#worker = worker;
      const selected = rows.filter(({ phase, session }) =>
        session && phases.has(phase) && (!this.needed || phase !== "completed"));
      for (const attention of [true, false]) {
        const group = selected.filter(({ phase }) => phase.startsWith("waiting_") === attention);
        if (!group.length) continue;
        const { session, phase } = group[0];
        // The OS receives no conversation ID, title, file path or prompt.
        const token = crypto.randomUUID();
        const words = copy.notifications;
        const body = group.length === 1 ? words[phase] : words.count(group.length, attention);
        worker.postMessage({ type: "show", token, body });
        this.#targets.set(token, session);
      }
    } catch {
      if (this.#epoch === epoch) this.error = true;
    }
  }

  clear(forget = false) {
    ++this.#epoch;
    this.busy = false;
    this.error = false;
    this.#targets.clear();
    // An OS worker can disappear before a disconnect. Local revocation still has to finish.
    try { this.#worker?.postMessage({ type: "clear" }); } catch {}
    this.#worker = null;
    if (!forget) return;
    this.#wanted = this.needed = false;
    try { this.#browser.localStorage.removeItem(this.#key); }
    catch { /* Forget in memory even if storage is closed. */ }
  }
}
