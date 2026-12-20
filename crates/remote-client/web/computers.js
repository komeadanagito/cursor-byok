//! The computers this device is paired with, and the one on screen.
const KEY = "cursor-byok-remote-computers";

/** What an app's pairing link holds: the computer's key, a one-time code, and its relay; null when it is not one. */
export function ticketOf(link) {
  const data = /^cursor-byok:\/\/pair\?d=([\w-]+)$/.exec(link?.trim() ?? "")?.[1];
  try {
    const { k: key, c: code, r: relay } = JSON.parse(atob(data.replaceAll("-", "+").replaceAll("_", "/")));
    return key ? { key, code: code || null, relay: Boolean(relay) } : null;
  } catch {
    return null;
  }
}

/** Each is `{ id, name, link, token }`; in a browser there is one, without a link. */
export class Computers {
  #storage;
  #kept;
  #key;
  #machine;
  #device;

  constructor(storage, machine = null) {
    this.#storage = storage;
    // A relay hosts multiple computers at one origin. Each tab is bound to its URL.
    this.#machine = machine;
    this.#key = machine ? KEY + ":" + machine : KEY;
    this.#kept = this.#read();
  }

  #read() {
    try {
      const value = JSON.parse(this.#storage?.getItem(this.#key) ?? "null");
      if (Array.isArray(value?.list)) {
        const list = value.list.filter(item => item && typeof item.id === "string" &&
          typeof item.token === "string" && item.token && (!this.#machine || item.id === this.#machine));
        return { current: this.#machine ?? value.current, list };
      }
    } catch { /* Corrupt or blocked storage starts unpaired. */ }
    return { current: null, list: [] };
  }

  #stillCurrent() {
    if (!this.#machine || !this.#storage) return true;
    return this.#read().list[0]?.token === this.current?.token;
  }

  get list() {
    return this.#kept.list;
  }

  get current() {
    return this.list.find(({ id }) => id === this.#kept.current) ?? null;
  }

  /** Paired again, it takes the place of what was known of it. */
  add({ id, link, token }) {
    if (this.#machine && this.#machine !== id) return;
    const name = this.list.find((known) => known.id === id)?.name ?? null;
    this.#keep({ current: id, list: [...this.list.filter((known) => known.id !== id), { id, name, link, token }] });
  }

  /** What the computer on screen says of itself: where it is now may have changed. */
  told({ name, link }) {
    const { current } = this;
    if (current && this.#stillCurrent()) this.#keep({ ...this.#kept, list: this.list.map((known) => (known === current ? { ...known, name, link: link ?? known.link } : known)) });
  }

  choose(id) {
    if (!this.#machine) this.#keep({ ...this.#kept, current: id });
  }

  forget(id) {
    const list = this.list.filter((known) => known.id !== id);
    const next = { current: this.#kept.current === id ? (list[0]?.id ?? null) : this.#kept.current, list };
    if (this.#stillCurrent()) this.#keep(next);
    else this.#kept = next;
  }

  #keep(kept) {
    this.#kept = kept;
    try {
      this.#storage?.setItem(this.#key, JSON.stringify(kept));
    } catch {
      this.#storage = null;
    }
  }

  /** One per browser profile or app install, made once and kept: a re-pairing is the same device again, not another entry on the computer. */
  get deviceId() {
    if (this.#device) return this.#device;
    const key = "cursor-byok-device-id";
    try {
      const stored = this.#storage?.getItem(key);
      if (stored && /^[a-f0-9-]{36}$/.test(stored)) return this.#device = stored;
    } catch { /* Use the in-memory id for this visit. */ }
    this.#device = crypto.randomUUID();
    try { this.#storage?.setItem(key, this.#device); } catch { /* Private tab. */ }
    return this.#device;
  }
}
