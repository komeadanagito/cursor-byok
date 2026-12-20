//! One of a few, all of them in sight.
import { h, icon } from "./dom.js";

/** `options` are [value, label, icon]; `show(value)` moves the mark without rebuilding anything. */
export function segments(label, options, pick) {
  const buttons = options.map(([value, text, iconName]) => h("button", {
    type: "button",
    role: "radio",
    onclick(event) {
      const rect = event.currentTarget.getBoundingClientRect();
      pick(value, { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 });
    },
  }, iconName ? icon(iconName) : null, h("span", {}, text)));
  const root = h("div", { class: "segments", role: "radiogroup", "aria-label": label }, buttons);
  root.style.setProperty("--count", options.length);
  root.addEventListener("keydown", event => {
    const index = buttons.indexOf(event.target);
    const step = { ArrowLeft: -1, ArrowUp: -1, ArrowRight: 1, ArrowDown: 1 }[event.key];
    if (index < 0 || !step || event.altKey || event.ctrlKey || event.metaKey) return;
    event.preventDefault();
    const next = buttons[(index + step + buttons.length) % buttons.length];
    next.focus();
    next.click();
  });
  root.show = (value) => {
    const at = options.findIndex(([option]) => option === value);
    root.style.setProperty("--at", at);
    buttons.forEach((button, index) => {
      button.tabIndex = index === at ? 0 : -1;
      button.setAttribute("aria-checked", String(index === at));
    });
  };
  return root;
}
