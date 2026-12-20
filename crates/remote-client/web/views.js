//! Which view is on screen, and how the phone's back leads from one to another.
const TABS = ["home", "settings"];

export class Views {
  #changed;
  #desktop;
  #beforeSettings = "home";

  /** `changed` hears the view that came on screen. */
  constructor(changed, { desktop = false } = {}) {
    this.#changed = changed;
    // An iframe's session history also consumes Back in the enclosing HashRouter.
    this.#desktop = desktop;
    if (desktop) return;
    history.replaceState({ view: "home" }, "");
    addEventListener("popstate", (event) => this.now !== "gate" && this.#show(event.state?.view ?? "home"));
  }

  get now() {
    return document.body.dataset.view;
  }

  /** Home is where back ends; every other view is one step further. */
  go(view) {
    if (view === this.now) return;
    if (this.#desktop) {
      if (view === "settings") this.#beforeSettings = this.now;
      return this.#show(view);
    }
    if (view === "home" && this.now === "settings") return history.back();
    history.pushState({ view }, "");
    this.#show(view);
  }

  back() {
    if (this.#desktop) return this.go(this.now === "settings" ? this.#beforeSettings : "home");
    history.back();
  }

  /** Nothing to go back to. */
  reset(view) {
    if (!this.#desktop) history.replaceState({ view: view === "gate" ? "home" : view }, "");
    this.#show(view);
  }

  #show(view) {
    if (view === "gate") document.getElementById("sheet").close();
    document.body.dataset.view = view;
    // A view pushed over a tab keeps it underneath.
    if (this.#desktop && view === "chat") document.body.dataset.tab = "home";
    else if (TABS.includes(view)) document.body.dataset.tab = view;
    this.#changed(view);
  }
}
