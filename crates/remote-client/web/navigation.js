//! Keeps T3 navigation inside the Agent frame, independent of the desktop Back button.
import { copy } from "./copy.js";
import { h, icon, redraw } from "./dom.js";
import { initialDraft, projectAgents, workspaceOf } from "./model.js";

// T3 useRememberLastUsedProject derives the project from a route or its unsent draft.
// Only navigation identifiers may survive a reload, never branch or permission choices.
export function desktopPlace(place, overview, promoted) {
  if (place.draft) return { workspace:place.draft, agent:place.agent };
  const workspace = workspaceOf(overview?.workspaces, place.session);
  const thread = workspace?.chats.find(chat => chat.id === place.session);
  return {
    session:place.session,
    workspace:workspace?.id ?? promoted?.draft,
    agent:thread?.agent ?? promoted?.agent ?? "cursor",
  };
}

// T3 resolveDefaultProjectRef prefers the remembered writable project before recent projects.
export function resolveDesktopPlace(overview, remembered) {
  const listed = remembered?.session && workspaceOf(overview.workspaces, remembered.session);
  if (listed) {
    const agent = listed.chats.find(chat => chat.id === remembered.session).agent ?? "cursor";
    const available = agent === "cursor" ? overview.cursor : projectAgents(overview, listed.id).includes(agent);
    if (available) return { session:remembered.session };
  }
  if (!listed && remembered?.session && overview.discovering?.includes(remembered.agent)) return null;
  const project = overview.workspaces.find(item => !item.host && item.id === remembered?.workspace);
  if (project) {
    const choices = projectAgents(overview, project.id);
    const agent = choices.includes(remembered.agent) ? remembered.agent : choices[0];
    if (agent) return { draft:project.id, agent };
  }
  return initialDraft(overview);
}

const samePlace = (left, right) => left && (left.session
  ? left.session === right.session
  : left.draft === right.draft && left.agent === right.agent);

export class WorkspaceHistory {
  #steps = [];
  #index = -1;

  clear() {
    this.#steps = [];
    this.#index = -1;
  }

  visit(place) {
    if (samePlace(this.#steps[this.#index], place)) return this.replace(place);
    this.#steps.splice(++this.#index, Infinity, place);
  }

  replace(place) {
    if (this.#index < 0) return this.visit(place);
    this.#steps[this.#index] = place;
  }

  #find(direction, present) {
    const delta = direction === "back" ? -1 : 1;
    for (let index = this.#index + delta; index >= 0 && index < this.#steps.length; index += delta) {
      if (!present || present(this.#steps[index])) return index;
    }
    return -1;
  }

  can(direction, present) {
    return this.#find(direction, present) >= 0;
  }

  move(direction, present) {
    const index = this.#find(direction, present);
    if (index < 0) return null;
    this.#index = index;
    return this.#steps[index];
  }
}

export function workspaceShortcut(event, mac) {
  if (event.defaultPrevented || event.repeat || event.isComposing || event.keyCode === 229) return null;
  if (!event.altKey && event.ctrlKey && !event.metaKey && event.key === "Tab") return event.shiftKey ? "previous" : "next";
  const mod = mac ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey;
  if (!mod) return null;
  if (event.altKey) return event.shiftKey ? null : ({KeyN:"scratch",KeyB:"panel",KeyE:"maximize"})[event.code] ?? null;
  if (event.code === "BracketLeft") return event.shiftKey ? "previous" : "back";
  if (event.code === "BracketRight") return event.shiftKey ? "next" : "forward";
  if (event.shiftKey) return event.code === "KeyO" || event.code === "KeyN" ? "new" : null;
  return ({ KeyK: "palette", KeyF: "find", KeyP: "files", KeyB: "sidebar", KeyN: "new" })[event.code] ?? null;
}

// From T3 ui/sidebar.tsx. Dragging through 75% of the minimum width signals collapse.
const MIN_WIDTH = 16 * 16;
const COLLAPSE_DRAG_RATIO = 0.75;
export function sidebarWidth(width, viewport) {
  return Math.round(Math.max(MIN_WIDTH, Math.min(Number.isFinite(width) ? width : MIN_WIDTH, viewport - 470, 520)));
}

export function sidebarDrag(width, viewport) {
  return { width: sidebarWidth(width, viewport), collapsed: width < MIN_WIDTH * (1 - COLLAPSE_DRAG_RATIO) };
}

export function navigation({ wide, width, save, collapse, move, history, present }) {
  const body = document.body;
  const sidebar = document.getElementById("sidebar");
  const rail = h("div", { class: "side-rail", role: "separator", tabindex: "0",
    "aria-orientation": "vertical", "aria-controls": "sidebar", "aria-label": copy.resizeSidebar });
  sidebar.after(rail);
  const arrows = ["back", "forward"].map(direction => h("button", {
    type: "button", class: "plain", "aria-label": copy.history[direction], title: copy.history[direction],
    onclick: () => move(direction),
  }, icon(direction === "back" ? "arrowLeft" : "arrowRight")));
  const controls = h("div", { class: "history-controls" }, arrows);
  const lead = document.querySelector(".chat-lead");
  lead.insertBefore(controls, lead.querySelector(".breadcrumb") ?? document.getElementById("chats"));
  let drag = null;
  let frame;
  function resize(value) {
    const next = sidebarWidth(value, innerWidth);
    body.style.setProperty("--sidebar-width", next + "px");
    rail.setAttribute("aria-valuenow", next);
    rail.setAttribute("aria-valuemin", MIN_WIDTH);
    rail.setAttribute("aria-valuemax", sidebarWidth(520, innerWidth));
  }
  function commit(next) {
    width = sidebarWidth(next, innerWidth);
    resize(width);
    save(width);
  }
  function end(event) {
    if (!drag || event.pointerId !== drag.id) return;
    const { start, left } = drag;
    drag = null;
    cancelAnimationFrame(frame);
    delete body.dataset.resizing;
    delete body.dataset.collapsePending;
    const result = sidebarDrag(start + event.clientX - left, innerWidth);
    if (event.type !== "pointerup") return resize(width);
    if (!result.collapsed) return commit(result.width);
    resize(width);
    collapse(true);
  }
  rail.addEventListener("pointerdown", event => {
    if (event.button || !event.isPrimary || drag) return;
    drag = { id: event.pointerId, left: event.clientX, start: sidebar.getBoundingClientRect().width };
    rail.setPointerCapture(drag.id);
    body.dataset.resizing = "sidebar";
  });
  rail.addEventListener("pointermove", event => {
    if (!drag || event.pointerId !== drag.id) return;
    cancelAnimationFrame(frame);
    frame = requestAnimationFrame(() => {
      const next = sidebarDrag(drag.start + event.clientX - drag.left, innerWidth);
      body.dataset.collapsePending = String(next.collapsed);
      resize(next.width);
    });
  });
  for (const event of ["pointerup", "pointercancel", "lostpointercapture"]) rail.addEventListener(event, end);
  rail.addEventListener("dblclick", () => commit(MIN_WIDTH));
  rail.addEventListener("keydown", event => {
    const current = sidebarWidth(width, innerWidth);
    const next = { ArrowLeft: current - 16, ArrowRight: current + 16, Home: MIN_WIDTH, End: 520 }[event.key];
    if (!next && event.key !== "Enter") return;
    event.preventDefault();
    if (event.key === "Enter") {
      collapse(true);
      document.getElementById("toggle-side").focus();
    } else commit(next);
  });
  resize(width);
  window.addEventListener("resize", () => resize(width));
  // As in T3 panelAnimations.ts, do not slide in the restored layout on first paint.
  requestAnimationFrame(() => requestAnimationFrame(() => body.dataset.ready = "true"));
  return collapsed => {
    sidebar.inert = collapsed && wide.matches;
    rail.hidden = collapsed || !wide.matches;
    const toggle = document.getElementById("toggle-side");
    toggle.setAttribute("aria-expanded", String(!collapsed));
    toggle.setAttribute("aria-controls", "sidebar");
    redraw(toggle, collapsed ? "collapsed" : "open", () => [icon(collapsed ? "panelLeft" : "panelLeftClose")]);
    arrows[0].disabled = !history.can("back", present);
    arrows[1].disabled = !history.can("forward", present);
    controls.hidden = !wide.matches;
  };
}
