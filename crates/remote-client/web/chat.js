//! Reconciles T3's message timeline, expandable work and turn actions in the shared QueryOne workspace.
import { imageWords } from "./images.js";
import { copy, locale } from "./copy.js";
import { h, icon } from "./dom.js";
import { lineText } from "./line.js";
import { copyButton, renderAnswer, writeText } from "./messageContent.js";
import { stepKind } from "./model.js";
import {
  computeElapsedMs, computeStableMessagesTimelineRows, deriveMessagesTimelineRows,
  followsCommandOutput, formatCompactDiffCount, shouldFollowWorkGroupAppend,
} from "./timeline.js";
import { formatElapsedSeconds, tallyParts, words, workEntryDisplayLabel } from "./timelineCopy.js";
import { observeVisibleAnimation, unobserveVisibleAnimation } from "./visibleAnimation.js";

const KIND_ICONS = { edit: "edit", run: "terminal", read: "file", search: "search", tool: "wrench", mixed: "layers" };
const decimal = new Intl.NumberFormat(locale, { maximumFractionDigits: 1 });
const stepState = row => ({ error: "failed", loading: "running" })[row.status] ?? "done";
export const leadOf = row => stepState(row) === "failed" ? "alert" : KIND_ICONS[stepKind(row)] ?? null;

function stepIcon(name) {
  if (!name) return null;
  const element = icon(name);
  element.classList.add("step-icon");
  return element;
}

function diffStat(additions = 0, deletions = 0) {
  if (!additions && !deletions) return null;
  const label = words.changes(additions, deletions);
  return h("span", { class: "diff-stat", role: "group", "aria-label": label, title: label },
    h("span", { class: "added", "aria-hidden": "true" }, "+" + formatCompactDiffCount(additions, decimal)),
    h("span", { class: "removed", "aria-hidden": "true" }, "−" + formatCompactDiffCount(deletions, decimal)));
}

function stepLine(row) {
  const { tool = {} } = row;
  const state = stepState(row);
  const kind = stepKind(row);
  const thought = row.wait ? lineText(row.wait) : state === "running" || row.seconds === undefined
    ? copy.thinking : copy.thought(formatElapsedSeconds(row.seconds));
  const title = kind === "thinking" ? thought : workEntryDisplayLabel(tool);
  const verb = state !== "done" ? null : kind === "edit" && tool.title !== "Delete" ? copy.edited : kind === "run" ? copy.ran : null;
  return [
    stepIcon(leadOf(row)),
    verb ? h("span", { class: "step-verb" }, verb) : null,
    h("span", { class: verb ? "step-detail" : "step-name", title }, title),
    tool.detail ? h("span", { class: "step-detail", title: tool.detail }, tool.detail) : null,
    diffStat(tool.added, tool.removed),
    state === "done" || kind === "thinking" ? null : h("span", { class: "step-state" }, copy[state]),
  ];
}

// T3 CommandOutputPanel follows the newest output independently of the whole thread.
function workBody(row, preview, previous) {
  const { tool = {} } = row;
  const output = tool.output || row.text;
  const body = previous ?? h("div", { class: "step-body" });
  const write = (name, value, label) => {
    let pre = body.querySelector("pre." + name);
    if (!value) {
      pre?.parentElement.remove();
      return;
    }
    if (!pre) {
      pre = h("pre", { class: name, tabindex: "0", dir: "auto" }, value);
      body.append(h("div", { class: "step-source" }, pre, copyButton(() => pre.textContent, label)));
      return;
    }
    const follow = name === "output" && followsCommandOutput(pre);
    writeText(pre, value);
    if (follow) pre.scrollTop = pre.scrollHeight;
  };
  write("command", tool.command, words.command);
  write("output", output, words.output);
  if (preview && !body.querySelector(".file-preview")) {
    body.prepend(h("button", { type: "button", class: "file-preview", onclick: preview }, copy.previewFile));
  }
  return body;
}

function todos(row) {
  const done = row.todos.filter(todo => todo.state === "completed").length;
  return h("section", { class: "todos" },
    h("h2", {}, copy.todos(done, row.todos.length)),
    h("ul", {}, row.todos.map(todo => h("li", { "data-state": todo.state },
      h("span", { class: "box" }, todo.state === "completed" ? icon("check") : todo.state === "cancelled" ? icon("cross") : null),
      todo.text))));
}

const emptyTimeline = () => ({ result: [], byId: new Map() });

export class Transcript {
  #state = emptyTimeline();
  #drawn = new Map();
  #expanded = new Map();
  #clock;
  #turnStartedAt = null;
  #liveTimerRow = null;
  #observed = new Set();
  #onPreview;
  #onCheckpointDiff;
  #onCheckpointRevert;

  constructor(root, { onPreview = null, onCheckpointDiff = null, onCheckpointRevert = null } = {}) {
    this.root = root;
    this.#onPreview = onPreview;
    this.#onCheckpointDiff = onCheckpointDiff;
    this.#onCheckpointRevert = onCheckpointRevert;
  }

  forget() {
    this.#state = emptyTimeline();
    this.#drawn.clear();
    this.#expanded.clear();
    this.#turnStartedAt = null;
    this.#liveTimerRow?.remove();
    this.#liveTimerRow = null;
    for (const el of this.#observed) unobserveVisibleAnimation(el);
    this.#observed.clear();
    this.#setClock(null);
    this.root.replaceChildren();
  }

  draw(rows, checkpoints = [], { running = false } = {}) {
    if (running) this.#turnStartedAt ??= Date.now();
    else this.#turnStartedAt = null;
    const next = computeStableMessagesTimelineRows(deriveMessagesTimelineRows(rows, checkpoints, { running }), this.#state);
    if (next !== this.#state) {
      const gone = id => this.#state.byId.has(id) && !next.byId.has(id);
      const replacesWait = gone("work:thinking");
      const nextDrawn = new Map();
      for (const row of next.result) {
        const last = this.#drawn.get(row.id);
        const old = this.#state.result[this.#state.byId.get(row.id)];
        const element = row === old ? last : this.#render(row, last);
        const replaces = row.kind === "human" ? gone("sending") : replacesWait;
        if (this.#drawn.size && !last && !replaces) element.classList.add("enter");
        nextDrawn.set(row.id, element);
      }
      for (const [id, element] of this.#drawn) {
        if (nextDrawn.get(id) !== element) element.remove();
      }
      let index = 0;
      for (const element of nextDrawn.values()) {
        if (this.root.children[index] !== element) this.root.insertBefore(element, this.root.children[index] ?? null);
        index++;
      }
      this.#state = next;
      this.#drawn = nextDrawn;
      this.#syncVisibleAnimations();
    }
    const tail = this.#state.result.at(-1);
    if (tail?.live) {
      this.#liveTimerRow?.remove();
      this.#liveTimerRow = null;
      this.#setClock(this.#drawn.get(tail.id)?.querySelector(".turn-time") ?? null, tail.checkpoint?.createdMs);
    } else if (running && this.#drawn.size) {
      if (!this.#liveTimerRow) {
        this.#liveTimerRow = h("div", { class: "turn-live-bar", role: "status", "aria-live": "off" },
          h("span", { class: "state", "data-state": "running" }),
          h("span", { class: "turn-time" }, formatElapsedSeconds(0)));
      }
      if (this.#liveTimerRow.parentElement !== this.root || this.root.lastElementChild !== this.#liveTimerRow) {
        this.root.append(this.#liveTimerRow);
      }
      this.#syncVisibleAnimations();
      this.#setClock(this.#liveTimerRow.querySelector(".turn-time"), this.#turnStartedAt);
    } else {
      this.#liveTimerRow?.remove();
      this.#liveTimerRow = null;
      this.#setClock(null);
    }
  }

  #syncVisibleAnimations() {
    if (typeof this.root.querySelectorAll !== "function") return;
    const active = new Set(this.root.querySelectorAll('.step[data-state="running"] .step-name, .state[data-state="running"], .todos [data-state="running"] .box'));
    for (const el of this.#observed) {
      if (!active.has(el) || !el.isConnected) {
        unobserveVisibleAnimation(el);
        this.#observed.delete(el);
      }
    }
    for (const el of active) {
      if (!this.#observed.has(el)) {
        observeVisibleAnimation(el);
        this.#observed.add(el);
      }
    }
  }

  // As in T3 tickTextContent, seconds advance without rerendering the timeline or composer.
  #setClock(element, start) {
    if (this.#clock?.element === element) return;
    clearInterval(this.#clock?.timer);
    this.#clock = null;
    if (!element) return;
    const tick = () => {
      const text = formatElapsedSeconds(computeElapsedMs(start, Date.now()) / 1000);
      if (element.textContent !== text) element.textContent = text;
    };
    tick();
    this.#clock = { element, timer: setInterval(tick, 1000) };
  }

  #render(group, last) {
    if (group.kind === "turn") return this.#turn(group.checkpoint, group.live);
    const [row] = group.rows;
    if (group.kind === "human") {
      return h("div", { class: "human-wrap" },
        h("div", { class: "human", "data-status": row.status, dir: "auto" },
          row.images ? h("small",{class:"image-count"},icon("image"),imageWords.count(row.images)) : null,
          row.text), row.text ? copyButton(row.text) : null);
    }
    if (group.kind === "assistant") return renderAnswer(last, group);
    if (group.kind === "todos") return todos(row);
    if (group.kind === "work-toggle") return this.#fold(group, last);
    return this.#step(row, last);
  }

  #turn(cp, live) {
    const clock = computeElapsedMs(cp.createdMs, live ? Date.now() : cp.completedMs);
    return h("div", { class: "turn-cp" },
      h("div", { class: "turn-cp-meta" },
        icon("clock"), h("span", {}, copy.checkpoint.turnLabel(cp.seq)),
        clock === null ? null : h("span", { class: "turn-time" }, formatElapsedSeconds(clock / 1000)),
        live ? h("span", {}, copy.checkpoint.inProgress) : null,
        !cp.afterRef ? null : h("span", {}, cp.filesChanged ? words.files(cp.filesChanged) : copy.checkpoint.noChanges),
        cp.afterRef ? diffStat(cp.additions, cp.deletions) : null),
      h("div", { class: "turn-cp-actions" },
        this.#onCheckpointDiff ? h("button", { type: "button", class: "turn-cp-btn", onclick: () => this.#onCheckpointDiff(cp) },
          icon("branch"), copy.checkpoint.viewDiff) : null,
        this.#onCheckpointRevert ? h("button", { type: "button", class: "turn-cp-btn", onclick: () => this.#onCheckpointRevert(cp) },
          icon("undo"), copy.checkpoint.revert) : null));
  }

  #details(key, line, body, opened = false) {
    const hydrate = () => {
      if (!details.open || details.childElementCount !== 1) return;
      details.append(details.renderBody());
      const output = details.querySelector("pre.output");
      if (output && details.parentElement?.dataset.state === "running") output.scrollTop = output.scrollHeight;
    };
    const toggle = () => {
      if (!details.isConnected) return;
      if (details._auto) {
        details._auto = false;
        hydrate();
        return;
      }
      this.#expanded.set(key, details.open);
      hydrate();
    };
    const details = h("details", { open: this.#expanded.get(key) ?? opened, ontoggle: toggle },
      h("summary", { class: "step-line" }, line.filter(Boolean), icon("right")));
    details.renderBody = body;
    details.hydrateBody = hydrate;
    hydrate();
    return details;
  }

  #fold({ id, rows, tally, summaryKind }, last) {
    const counted = ["read", "searched", "ran", "used"].filter(name => tally[name]);
    const phrase = (name, index) => {
      const [verb, noun] = tallyParts(name, tally[name]);
      return [index ? copy.tally.separator : "", verb, h("b", {}, String(tally[name])), noun];
    };
    const summary = h("span", { class: "step-summary" }, counted.flatMap(phrase),
      tally.seconds ? h("span", { class: "faint" }, counted.length ? " · " : "", copy.tally.thought(tally.seconds))
        : counted.length ? null : words.reasoning(rows.length));
    const line = [stepIcon(KIND_ICONS[summaryKind] ?? "layers"), summary];
    const body = () => this.#workList(rows);
    if (last?.classList.contains("work-group")) {
      const details = last.firstElementChild;
      details.firstElementChild.replaceChildren(...line, icon("right"));
      details.renderBody = body;
      if (details.children[1]) this.#workList(rows, details.children[1]);
      return last;
    }
    return h("div", { class: "step steps work-group" }, this.#details(id, line, body, rows.some(row => this.#expanded.get(row.key))));
  }

  #workList(rows, list = h("ol", { class: "steps folded" })) {
    const previous = list.rows ?? [];
    const follow = shouldFollowWorkGroupAppend(previous, rows, list.scrollHeight - list.scrollTop - list.clientHeight);
    for (const [index, row] of rows.entries()) {
      if (row === previous[index]) continue;
      const old = list.children[index];
      const next = this.#step(row, row.key === previous[index]?.key ? old : null, true);
      if (!old) list.append(next);
      else if (next !== old) old.replaceWith(next);
    }
    while (list.childElementCount > rows.length) list.lastElementChild.remove();
    list.rows = rows;
    if (follow) list.scrollTop = list.scrollHeight;
    return list;
  }

  #step(row, last, nested = false) {
    const { tool = {} } = row;
    const kind = stepKind(row);
    const preview = tool.path && this.#onPreview ? () => this.#onPreview(tool.path) : null;
    const line = stepLine(row).filter(Boolean);
    const step = last?.dataset.kind === kind ? last : h(nested ? "li" : "div", { class: nested ? "step" : "step steps", "data-kind": kind });
    step.dataset.state = stepState(row);
    const hasLiveOutput = row.status === "loading" && Boolean(tool.output || row.text);
    const shouldAutoOpen = hasLiveOutput && this.#expanded.get(row.key) !== false;
    if (tool.command || tool.output || row.text) {
      const details = step.querySelector("details");
      if (details) {
        details.firstElementChild.replaceChildren(...line, icon("right"));
        const body = details.querySelector(".step-body");
        if (body) workBody(row, preview, body);
        else details.renderBody = () => workBody(row, preview);
        if (shouldAutoOpen && !details.open && this.#expanded.get(row.key) === undefined) {
          details._auto = true;
          details.open = true;
          details.hydrateBody?.();
        }
      } else {
        step.replaceChildren(this.#details(row.key, line, () => workBody(row, preview), shouldAutoOpen));
      }
    } else {
      step.replaceChildren(preview
        ? h("button", { type: "button", class: "step-line step-file", onclick: preview }, line)
        : h("div", { class: "step-line" }, line));
    }
    return step;
  }
}
