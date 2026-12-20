//! Settings: how the page looks and feels, and the computer it is connected to.
import { copy } from "./copy.js";
import { h, icon, redraw } from "./dom.js";
import { feels, vibrates } from "./feel.js";
import { desktop, native, route, version } from "./native.js";
import { segments } from "./segments.js";

export class Settings {
  #look;
  #computer = h("div", { class: "card" });
  #feel = h("div", { class: "card" });
  #notifications = h("div", { class: "card" });
  #about = h("div", { class: "card" });
  #confirming = false;
  #actions;
  #shown = null;

  /** `actions`: onTheme(theme), onFeel(name, on), onComputer(id), onPair(), onLeave(). */
  constructor(root, actions) {
    this.#actions = actions;
    this.#look = segments(copy.appearance, ["auto", "light", "dark"].map((theme, index) => [theme, copy.themeOption[theme], ["monitor", "sun", "moon"][index]]), actions.onTheme);
    const group = (title, ...content) => h("section", { class: "settings-group" }, h("h2", {}, title), ...content);
    root.replaceChildren(group(copy.appearance, this.#look), group(copy.feel.title, this.#feel), ...(actions.notifications ? [group(copy.notifications.title, this.#notifications)] : []), group(copy.computer, this.#computer), ...(native ? [group(copy.about, this.#about)] : []));
  }

  async draw(state, computers) {
    this.#shown = [state, computers];
    this.#look.show(state.theme);
    this.#drawFeel();
    this.#drawNotifications();
    this.#drawComputer(state, computers, native && state.online ? await route() : null);
  }

  opened() {
    this.#confirming = false;
    if (native) version().then((text) => this.#about.replaceChildren(row(copy.version, text)));
  }

  #drawFeel() {
    const names = ["haptics", "sound"].filter((name) => name !== "haptics" || vibrates());
    redraw(this.#feel, JSON.stringify(names.map(feels)), () =>
      names.map((name) =>
        option(copy.feel[name], copy.feel.notes[name], feels(name), () => this.#actions.onFeel(name, !feels(name))),
      ),
    );
  }

  #drawNotifications() {
    const alerts = this.#actions.notifications;
    if (!alerts) return;
    const { available, enabled, denied, needed, busy, error } = alerts;
    const words = copy.notifications;
    redraw(this.#notifications, JSON.stringify([available, enabled, denied, needed, busy, error]), () => {
      if (!available) return [h("div", { class: "card-row" }, h("span", { class: "switch-words" }, h("small", {}, words.unsupported)))];
      const note = denied ? words.denied : error ? words.enableFailed : words.active;
      const toggle = async () => {
        const operation = alerts.enable(!enabled);
        this.#drawNotifications();
        await operation;
        this.#drawNotifications();
      };
      return [
        option(words.enabled, note, enabled, toggle, busy || denied),
        enabled && option(words.needed, words.note, needed, () => {
          alerts.onlyNeeded(!needed);
          this.#drawNotifications();
        }),
      ];
    });
  }

  #drawComputer({ online, overview }, { list, current }, way) {
    const cursor = online && Boolean(overview?.cursor ?? overview?.reachable);
    const agents = (overview?.agents ?? []).map(({ id, available }) => ({
      id,
      available: online && Boolean(available),
    }));
    redraw(
      this.#computer,
      JSON.stringify([
        online,
        cursor,
        agents,
        way,
        this.#confirming,
        list.map(({ id, name }) => [id, name]),
        current?.id,
      ]),
      () => [
        ...(native ? list.map(({ id, name }) => h("button", { type: "button", class: "card-row", "aria-current": id === current?.id ? "true" : undefined, onclick: () => this.#actions.onComputer(id) }, icon("monitor"), h("span", {}, name ?? copy.computer), id === current?.id ? icon("check") : null)) : []),
        row(copy.connection, online ? copy.connected : copy.offline, online ? "online" : "offline"),
        way ? row(copy.route, copy.routes[way]) : null,
        row(copy.agents.cursor, cursor ? copy.connected : copy.notConnected, cursor ? "online" : "offline"),
        ...agents.map(({ id, available }) =>
          row(copy.agents?.[id] ?? id, available ? copy.agentReady : copy.agentUnavailable, available ? "online" : "offline"),
        ),
        native ? h("button", { type: "button", class: "card-row", onclick: this.#actions.onPair }, icon("plus"), h("span", {}, copy.addComputer)) : null,
        this.#actions.directory ? h("a", { class: "card-row", href: this.#actions.directory }, icon("back"), h("span", {}, copy.cloudDirectory)) : null,
        desktop ? null : h("button", { type: "button", class: "card-row danger", onclick: () => this.#leave() }, icon("cross"), h("span", {}, this.#confirming ? copy.leaveSure : copy.leave)),
      ],
    );
  }

  /** Asked twice: pairing again needs the computer. */
  #leave() {
    if (this.#confirming) return this.#actions.onLeave();
    this.#confirming = true;
    this.draw(...this.#shown);
  }
}

function option(label, note, on, onclick, disabled = false) {
  return h("button", { type: "button", class: "card-row", role: "switch", "aria-checked": String(on), onclick, disabled },
    h("span", { class: "switch-words" }, h("span", {}, label), h("small", {}, note)),
    h("span", { class: "switch", "aria-hidden": "true" }));
}

const row = (name, value, state) => h("div", { class: "card-row" }, h("span", {}, name), h("span", { class: "card-value" }, state ? h("span", { class: "state", "data-state": state }) : null, value));
