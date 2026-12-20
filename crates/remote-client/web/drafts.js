//! Keeps unsent text scoped to one computer and project or thread.
const prefix = "queryone:composer:";

// T3 composerDraftStore.mergeComposerDraftStates writes only keys changed in
// this tab. A delayed acknowledgement must not clear a newer draft in a peer.
export class Drafts {
  #storage;
  #memory = new Map();

  constructor(storage) {
    this.#storage = storage;
  }

  #read(computer) {
    if (this.#memory.has(computer)) return this.#memory.get(computer);
    try {
      const entries = JSON.parse(this.#storage?.getItem(prefix + computer) ?? "[]");
      return new Map(entries.filter(([key,text]) => typeof key === "string" && typeof text === "string"));
    } catch {
      return new Map();
    }
  }

  get(computer, key) {
    return this.#read(computer).get(key) ?? "";
  }

  save(computer, key, text) {
    if (!key || !computer) return;
    const drafts = this.#read(computer);
    if (text) drafts.set(key, text);
    else drafts.delete(key);
    this.#write(computer, drafts);
  }

  forget(computer) {
    this.#write(computer, new Map());
  }

  #write(computer, drafts) {
    try {
      if (drafts.size) this.#storage.setItem(prefix + computer, JSON.stringify([...drafts]));
      else this.#storage.removeItem(prefix + computer);
      this.#memory.delete(computer);
    } catch {
      // A blocked or full storage area should never prevent composing.
      this.#memory.set(computer, drafts);
    }
  }
}
