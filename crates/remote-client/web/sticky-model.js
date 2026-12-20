//! Restores explicitly selected models to fresh desktop drafts after validating the live catalog.
const options = ["context", "effort"];

// T3 Code composerDraftStore.ts setStickyModelSelection/applyStickyState, scoped to the host project.
export class StickyModels {
  #pending;

  constructor(computer, read, write, command) {
    this.key = (workspace, agent) => "agent-model:" + JSON.stringify([computer, workspace, agent]);
    this.read = read;
    this.write = write;
    this.command = command;
  }

  save(workspace, agent, model, selection) {
    if (!workspace || !model) return;
    const key = this.key(workspace, agent);
    const previous = this.read(key);
    const next = { model };
    for (const kind of options) {
      const id = selection[kind] ?? (previous?.model === model ? previous[kind] : null);
      if (typeof id === "string" && id) next[kind] = id;
    }
    this.write(key, JSON.stringify(next));
  }

  cancel() {
    this.#pending = null;
  }

  async enter(place, explicit = {}) {
    this.cancel();
    if (!place.draft || place.session || explicit.model || explicit.context || explicit.effort) return;
    const saved = this.read(this.key(place.draft, place.agent ?? "cursor"));
    if (!saved?.model || typeof saved.model !== "string") return;
    const pending = this.#pending = { place, saved };
    const menu = await this.command({ type: "menu", kind: "model" });
    if (this.#pending !== pending || menu.type !== "menu" || !menu.items.some(item => item.id === saved.model)) return;
    const reply = await this.command({ type: "pick", kind: "model", id: saved.model });
    if (this.#pending !== pending || reply.type !== "done") return;
    pending.accepted = true;
    // Picking the host default leaves its snapshot unchanged, so there is no second chat.
    if (pending.chat) this.hear(place, pending.chat);
  }

  hear(place, chat) {
    const pending = this.#pending;
    if (!pending || pending.place !== place) return;
    pending.chat = chat;
    if (!pending.accepted || !chat.open || chat.modelId !== pending.saved.model) return;
    this.cancel();
    for (const kind of options) {
      const id = pending.saved[kind];
      const setting = chat.tuning?.[kind];
      if (id && setting?.now !== id && setting?.items.some(item => item.id === id)) {
        void this.command({ type: "pick", kind, id });
      }
    }
  }
}
