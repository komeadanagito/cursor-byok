//! The conversations as folders: by project, date or status, a few of each until more are asked for.
import { copy, locale } from "./copy.js";
import { h, icon, redraw } from "./dom.js";
import { formatAge, groupOpen, groupThreads, projectPreview } from "./model.js";

const HOLD_MS = 450;

export const notice = ([title, body], iconName) =>
  h("div", { class: "notice" }, iconName ? h("div", { class: "notice-icon" }, icon(iconName)) : null, h("strong", {}, title), body ? h("p", {}, body) : null);

const stateMark = (state) => (state === "waiting" || state === "running" ? h("span", { class: "state", "data-state": state, role: "img", "aria-label": copy.state[state] }) : null);

/** Calls `held` on touch long-press or desktop right-click context menu. */
function onHold(element, held) {
  let timer;
  let done = false;
  const cancel = () => clearTimeout(timer);
  element.addEventListener("pointerdown", (event) => {
    done = false;
    if (event.pointerType !== "mouse") timer = setTimeout(() => ((done = true), held(null)), HOLD_MS);
  });
  for (const name of ["pointerup", "pointercancel", "pointerleave"]) element.addEventListener(name, cancel);
  element.addEventListener("contextmenu", (event) => {
    event.preventDefault();
    held({ x: event.clientX, y: event.clientY });
  });
  element.addEventListener("click", (event) => done && event.stopImmediatePropagation(), true);
  return element;
}

export function threadRow(item, { onSelectThread, onTogglePin, onThreadMenu }, project = null) {
  return h(
    "div",
    { class: "thread-row", "data-session": item.id },
    onHold(
      h(
        "button",
        { type: "button", class: "thread-main", onclick: () => onSelectThread(item) },
        stateMark(item.state),
        h("span", { class: "thread-title" }, item.label || copy.untitled),
        item.agent ? h("span", { class: "thread-agent", "data-agent": item.agent }, copy.agentShort?.[item.agent] ?? item.agent) : null,
        project ? h("span", { class: "thread-project" }, project) : null,
        h("span", { class: "thread-time" }, formatAge(item.ageMinutes, locale)),
      ),
      (point) => onThreadMenu(item, point),
    ),
    h("button", { type: "button", class: "thread-pin", "aria-pressed": String(item.pinned), "aria-label": item.pinned ? copy.unpin : copy.pin, title: item.pinned ? copy.unpin : copy.pin, onclick: () => onTogglePin(item.id) }, icon("pin")),
  );
}

/** Shown on what is there already: neither time passing nor another chat opening rebuilds a folder mid-motion. */
const PASSING = ["current", "ageMinutes"];
const lasting = (key, value) => (PASSING.includes(key) ? undefined : value);

const noteOf = ({ items }) => {
  if (!items.length) return copy.noChats;
  const age = Math.min(...items.map((item) => item.ageMinutes));
  return copy.folderNote(items.length, formatAge(age, locale), age < 1);
};

/** Folders keep their elements while they read the same, so opening and folding one moves nothing else. */
export class Conversations {
  root = h("div", { class: "conversations" });
  #actions;
  #groups = new Map();
  #showAll = new Set();
  #last = null;

  constructor(actions) {
    this.#actions = actions;
  }

  draw(view) {
    this.#last = view;
    const { overview, current, groupBy, folders, threads } = view;
    const workspaces = overview?.workspaces ?? [];
    if (!workspaces.length) {
      this.#groups.clear();
      const wording = overview ? view.empty ? [[view.empty], "folder"] : (overview.reachable ? [copy.noWorkspaces, "folder"] : [copy.unreachable, "wifiOff"]) : null;
      redraw(this.root, JSON.stringify(wording), () => [wording ? notice(...wording) : h("div", { class: "skeleton", "aria-label": copy.connecting }, h("i"), h("i"), h("i"))]);
      return;
    }
    const groups = groupThreads(workspaces, threads, groupBy);
    const next = new Map();
    for (const group of groups) {
      const last = this.#groups.get(group.id);
      const open = groupOpen(group, folders);
      const showAll = this.#showAll.has(group.id);
      const preview = group.kind === "project"
        ? projectPreview(group.items, current, !open, showAll)
        : { items: group.items, hidden: 0 };
      const signature = JSON.stringify([group, open, showAll, preview], lasting);
      next.set(group.id, last?.signature === signature ? last : { signature, element: this.#group(group, preview, open, showAll) });
      const { element } = next.get(group.id);
      element.dataset.open = String(open || (group.kind === "project" && preview.items.length > 0));
      element.querySelector(".folder-note").textContent = noteOf(group);
      element.querySelectorAll(".thread-time").forEach((time, index) => (time.textContent = formatAge(preview.items[index].ageMinutes, locale)));
      element.querySelector(".folder-toggle").setAttribute("aria-expanded", String(open));
      element.querySelector(".folder-fold").inert = element.dataset.open !== "true";
    }
    this.#groups = next;
    const elements = [...next.values()].map(({ element }) => element);
    if (elements.length !== this.root.childElementCount || elements.some((element, index) => this.root.children[index] !== element)) this.root.replaceChildren(...elements);
    this.root.drawn = null;
    for (const row of this.root.querySelectorAll(".thread-row")) row.setAttribute("aria-current", String(row.dataset.session === current));
  }

  #group(group, { items, hidden }, open, showAll) {
    const { onFold, onNewChat } = this.#actions;
    const project = group.kind === "project";
    const label = group.title ?? (group.kind === "pinned" ? copy.pinned : group.kind === "date" ? copy.dateBucket[group.bucket] : copy.statusBucket[group.bucket]);
    const total = group.items.length;
    const state = ["waiting", "running"].find((it) => group.items.some((item) => item.state === it));
    const rows = items.map((item) => threadRow(item, this.#actions, project ? null : item.project));
    const more = open && hidden
      ? h("button", { type: "button", class: "more", onclick: () => {
          if (showAll) this.#showAll.delete(group.id);
          else this.#showAll.add(group.id);
          this.draw(this.#last);
        } }, showAll ? copy.showLess : copy.showMore(hidden), icon(showAll ? "up" : "down"))
      : null;
    return h(
      "section",
      { class: "folder", "data-kind": group.kind, "data-empty": total ? undefined : "true" },
      h(
        "div",
        { class: "folder-head" },
        h(
          "button",
          { type: "button", class: "folder-toggle", onclick: () => onFold(group.id, !open) },
          h("span", { class: "folder-icon" }, icon(group.host ? "remote" : { pinned: "pin", project: "folder", date: "clock", status: "status" }[group.kind])),
          h("span", { class: "folder-names" }, h("span", { class: "folder-name" }, label), h("span", { class: "folder-note" })),
          stateMark(state),
          total && !open ? h("span", { class: "folder-count" }, String(total)) : null,
          total ? icon("down") : null,
        ),
        project && !group.host ? h("button", { type: "button", class: "folder-add", title: copy.newChat, "aria-label": `${copy.newChat}: ${label}`, onclick: () => onNewChat(group.workspace) }, icon("plus")) : null,
      ),
      h("div", { class: "folder-fold" }, h("nav", { class: "thread-list", "aria-label": label }, rows, more)),
    );
  }
}
