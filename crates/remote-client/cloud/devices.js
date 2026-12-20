//! Lists browser sign-ins separately from host bindings and paired phone credentials.
import { h, icon, redraw } from "./dom.js";
import { copy } from "./language.js";
import { browserSessions } from "./session.js";

const format = new Intl.DateTimeFormat(document.documentElement.lang, {dateStyle:"short",timeStyle:"medium"});
const time = device => copy.browserTime(format.format(device.issued_at_ms), format.format(device.expires_at_ms));

export function browserDirectory(onEnd) {
  const count = h("span", {class:"browser-count"});
  const summary = h("summary", {}, icon("monitor"), h("strong",{},copy.browsers), count, icon("down"));
  const list = h("ul");
  const root = h("details", {class:"browser-sessions"}, summary, h("p",{},copy.browserHelp), list);
  root.addEventListener("toggle", () => {
    if (!root.open || root.getBoundingClientRect().bottom <= innerHeight) return;
    const behavior = matchMedia("(prefers-reduced-motion: reduce)").matches ? "instant" : "smooth";
    summary.scrollIntoView({block:"start",behavior});
  });
  function draw(devices) {
    const visible = browserSessions(devices, Date.now());
    const total = String(visible.length);
    if (count.textContent !== total) count.textContent = total;
    // Preserve keyboard focus and the expanded section across identical background snapshots.
    redraw(list, JSON.stringify(visible), () => visible.map(device => h("li", {"data-browser-session":""},
      h("div", {class:"identity"},
        h("strong", {}, device.name),
        h("small", {}, time(device))),
      device.current
        ? h("span", {class:"this-browser"}, icon("check"), copy.current)
        : h("button", {type:"button", "data-action":"logout-device",
          "aria-label":copy.endBrowser + " · " + device.name + " · " + time(device), onclick:() => onEnd(device)}, copy.endBrowser))));
  }
  function clear() {
    root.open = false;
    list.replaceChildren();
    list.drawn = null;
  }
  return { root, draw, clear, focus:() => summary.focus() };
}

export function logoutConfirmation(device, cancel, confirm) {
  return h("div", {class:"browser-confirm"},
    h("h1", {id:"confirm-title"}, copy.browserConfirm(device.name)),
    h("small", {}, time(device)),
    h("p", {id:"confirm-detail"}, copy.browserHelp),
    h("div", {class:"submit-row"},
      h("button",{type:"button",onclick:cancel},copy.cancel),
      h("button",{type:"button",class:"remove",onclick:confirm},copy.endBrowser)));
}
