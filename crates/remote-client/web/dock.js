//! Below the transcript, in thumb's reach: what Cursor waits for, its mode and model, and the message box.
import { Drafts } from "./drafts.js";
import { agentLogo, logo } from "./brands.js";
import { copy } from "./copy.js";
import { h, icon, redraw } from "./dom.js";
import { answersOf, toggleOption } from "./model.js";
import { bars, contextName, effortName, levelOf } from "./tune.js";

const ASKED_ICONS = { command: "terminal", write: "edit", delete: "edit", read: "file", mcp: "wrench", web_search: "search", web_fetch: "search", plan: "layers" };

// Browsers break lines inside "--"; a command must read as it will run.
const words = (text) => text.split(/(\s+)/).map((part) => (part.trim() ? h("span", { class: "word" }, part) : part));

/** What is chosen and typed so far, by what asked; Cursor hears of it only when it is submitted. */
const given = new Map();

export function approvalTitle(agent, kind) {
  const name = copy.agents[agent ?? "cursor"];
  return name + " " + (copy.asked[kind] ?? copy.asked.unknown);
}

/** Shows what is asked, oldest first, or nothing. `run` carries out a command. */
export function drawAsked(root, chat, run) {
  const asked = chat?.asked ?? [];
  redraw(root, JSON.stringify([chat?.agent, asked]), () => {
    for (const id of given.keys()) if (!asked.some((item) => item.id === id)) given.delete(id);
    if (!asked.length) return [];
    const [first, ...rest] = asked;
    const title = approvalTitle(chat.agent, first.kind);
    return [
      ...(first.kind === "questions" ? questions(first, run, title) : approval(first, run, title)),
      rest.length ? h("p", { class: "asked-more" }, copy.more(rest.length)) : null,
    ];
  });
  root.hidden = !root.childElementCount;
}

/** Buttons that answer once: they come back only if the answer was not taken. */
function answering(id, run) {
  const buttons = [];
  const button = (label, kind, verdict) => {
    const element = h("button", { type: "button", class: kind, onclick: async () => {
      for (const other of buttons) other.disabled = true;
      const reply = await run({ type: "answer", id, verdict: verdict() });
      if (reply.type === "refused") for (const other of buttons) other.disabled = false;
    } }, label);
    buttons.push(element);
    return element;
  };
  return button;
}

function approval({ id, kind, subject, why }, run, title) {
  const button = answering(id, run);
  const text = kind === "switch_mode" ? (copy.modes[subject] ?? subject) : subject;
  return [
    h("p", { class: "asked-title", "data-tone": "caution" }, icon(ASKED_ICONS[kind] ?? "alert"), title),
    text ? h("pre", { class: "asked-subject", tabindex: "0" }, words(text)) : null,
    why ? h("p", { class: "asked-why" }, why) : null,
    kind === "unknown" ? null : h("div", { class: "asked-buttons" }, button(copy.approve, "go", () => "approve"), button(copy.approveAlways, "quiet", () => "always"), button(copy.reject, "quiet", () => "reject")),
  ];
}

function questions({ id, list }, run, title) {
  const answers = given.get(id) ?? {};
  given.set(id, answers);
  const button = answering(id, run);
  const submit = button(copy.answer, "go", () => ({ answers: answersOf(list, answers) }));
  const ready = () => (submit.disabled = !answersOf(list, answers));
  const question = ({ id: question, text, multiple, options }) => {
    const answer = (answers[question] ??= { options: [], text: "" });
    const show = () => {
      elements.forEach((element, index) => element.setAttribute("aria-pressed", String(answer.options.includes(options[index].id))));
      ready();
    };
    const elements = options.map((option, index) =>
      h("button", { type: "button", class: "option", onclick: () => ((answer.options = toggleOption(answer.options, option.id, multiple)), show()) }, h("span", { class: "box", "aria-hidden": "true" }, String(index + 1)), option.label),
    );
    const field = h("textarea", { class: "freeform", rows: "1", placeholder: copy.freeform, "aria-label": copy.freeform, oninput: () => ((answer.text = field.value), ready()) });
    field.value = answer.text;
    show();
    return h("fieldset", { class: "question" }, h("legend", {}, text), elements, field);
  };
  return [
    h("p", { class: "asked-title", "data-tone": "accent" }, icon("question"), title),
    list.map(question),
    h("div", { class: "asked-buttons" }, submit, button(copy.skip, "quiet", () => "reject")),
  ];
}

/** Why the last turn ended early. */
export function drawPanel(root, chat) {
  const error = chat?.error ?? null;
  redraw(root, JSON.stringify(error), () => (error === null ? [] : [h("div", { class: "turn-error", role: "status" }, icon("alert"), h("span", {}, error || copy.failedTurn))]));
  root.hidden = !root.childElementCount;
}

export function modeIcon(mode) {
  if (mode === "plan") return "list";
  if (mode === "bypassPermissions" || mode === "never" || mode === "acceptEdits") return "zap";
  if (mode === "agent" || mode === "auto" || mode === "multitask") return "sparkles";
  return "shield";
}

const chip = (kind, mark, text, onclick, ...end) => h("button", { type: "button", class: `chip chip-${kind}`, "aria-label": `${kind === "agent" ? copy.newChatWith : copy[kind]}: ${text}`, onclick }, mark, h("span", {}, text), ...end);

/** Only a draft can change driver without handing off the conversation. */
export function drawChips(root, chat, { menu, tune, worktree, onWorktree, onAgent, add, addLabel, expanded = false, wide = false }) {
  const { mode, model, modelName, tuning } = chat ?? {};
  const wtKey = worktree ? [worktree.enabled, worktree.branch ?? ""] : null;
  const agent = chat?.draft && onAgent ? chat.agent ?? "cursor" : null;
  const modelLabel = [model || copy.model, wide && tuning?.effort && effortName(tuning.effort)].filter(Boolean).join(" ");
  const modelButton = () => {
    const button = chip("model", logo(modelName, model) ?? icon("cpu"), modelLabel, (e) => menu("model", null, e?.currentTarget), wide ? null : icon("down"));
    button.setAttribute("aria-haspopup", "dialog");
    button.setAttribute("aria-controls", "sheet");
    button.setAttribute("aria-expanded", String(expanded));
    return button;
  };
  redraw(root, JSON.stringify([wide, agent, chat?.open, mode, model, modelName, tuning, wtKey]), () => [
    add && chat?.open ? h("button", { type:"button", class:"chip chip-add", "aria-label":addLabel,
      "aria-haspopup":"dialog", title:addLabel, onclick:(e) => add(e?.currentTarget) }, icon("paperclip")) : null,
    agent ? chip("agent", agentLogo(agent), copy.agents[agent], (e) => onAgent(e?.currentTarget), icon("down")) : null,
    !wide && mode ? chip("mode", icon(modeIcon(mode)), copy.modes[mode] ?? mode, (e) => menu("mode", null, e?.currentTarget), icon("down")) : null,
    chat?.open ? modelButton() : null,
    !wide && tuning?.context ? chip("context", icon("context"), contextName(tuning.context), tune) : null,
    !wide && tuning?.effort ? chip("effort", bars(tuning.effort.items.length, levelOf(tuning.effort)), effortName(tuning.effort), tune) : null,
    !wide && worktree
      ? chip(
          "worktree",
          icon("branch"),
          worktree.enabled ? copy.git.worktreeOn(worktree.branch) : copy.git.worktreeOff,
          (e) => onWorktree(e?.currentTarget),
        )
      : null,
  ]);
}

/** In place of the message box, where Cursor lets nothing be sent. */
export function drawReadOnly(root, chat) {
  redraw(root, JSON.stringify([chat?.readOnly, chat?.model, chat?.modelName]), () => (chat?.readOnly ? [h("span", {}, copy.readOnly), chat.model ? h("span", { class: "chip chip-model" }, logo(chat.modelName, chat.model), h("span", {}, chat.model)) : null] : []));
  root.hidden = !root.childElementCount;
}

/** The message box; it empties at once, and gets its text back if Cursor does not take it. */
export class Composer {
  #drafts;
  #computer;
  #place = null;
  #running = false;
  #images = 0;
  #processing = false;
  #busy = null;
  #send;
  #stop;

  constructor(form, send, stop, storage) {
    this.#drafts = new Drafts(storage);
    this.#send = send;
    this.#stop = stop;
    this.field = form.querySelector("textarea");
    this.button = form.querySelector("button[type=submit]");
    this.field.setAttribute("aria-label", copy.message);
    form.addEventListener("submit", (event) => {
      event.preventDefault();
      this.#submit();
    });
    this.field.addEventListener("input", () => this.#edit());
    // Reflow long drafts when the sidebar, inspector or software keyboard changes width.
    if (globalThis.ResizeObserver) {
      let width = 0;
      new ResizeObserver(([entry]) => {
        const next = entry.contentRect.width;
        if (next === width) return;
        width = next;
        if (width) requestAnimationFrame(() => this.#resize());
      }).observe(this.field);
    }
    this.field.addEventListener("keydown", (event) => {
      // T3 Code composerSubmissionIntentForKey: IME confirmation and held Enter never dispatch.
      if (event.key !== "Enter" || event.isComposing || event.keyCode === 229 || event.repeat || event.shiftKey || event.altKey) return;
      const softwareEnter = matchMedia("(pointer: coarse)").matches && event.code === "";
      if (softwareEnter && !event.metaKey && !event.ctrlKey) return;
      event.preventDefault();
      // Interrupt is an explicit button action, never an empty prompt submission.
      if (this.#hasInput()) this.#submit();
    });
  }

  update(place, running, computer = "desktop") {
    const moved = place !== this.#place || computer !== this.#computer;
    if (!moved && this.#running === running) return;
    this.#place = place;
    this.#computer = computer;
    if (moved) {
      const sending = this.#busy?.place === place && this.#busy.computer === computer;
      this.field.value = sending ? this.#busy.next : this.#drafts.get(computer,place);
    }
    this.#running = running;
    this.#show();
  }

  reset(revoked) {
    this.#images = 0;
    this.#processing = false;
    if (revoked) this.#drafts.forget(revoked);
    this.#busy = null;
    this.#place = null;
    this.#computer = null;
    this.field.value = "";
    this.#show();
  }

  setDraft(text) {
    this.field.value = text ?? "";
    this.#edit();
    this.field.focus();
  }

  #edit() {
    const text = this.field.value;
    if (this.#busy?.place === this.#place && this.#busy?.computer === this.#computer) this.#busy.next = text;
    this.#drafts.save(this.#computer, this.#place, text);
    this.#show();
  }

  attachments(count, processing) {
    if (this.#images === count && this.#processing === processing) return;
    this.#images = count;
    this.#processing = processing;
    this.#show();
  }

  #hasInput = () => Boolean(this.field.value.trim() || this.#images);
  #stops = () => this.#running && !this.#hasInput();

  #show() {
    const stops = this.#stops();
    this.field.placeholder = this.#running ? copy.queueMessage : copy.message;
    this.button.disabled = this.#processing || Boolean(this.#busy) || (!stops && !this.#hasInput());
    this.button.dataset.action = stops ? "stop" : "send";
    this.button.setAttribute("aria-label", stops ? copy.stop : copy.send);
    redraw(this.button, String(stops), () => [icon(stops ? "stop" : "send")]);
    this.#resize();
  }

  #resize() {
    this.field.style.height = "auto";
    this.field.style.height = `${this.field.scrollHeight + 2}px`;
  }

  async #submit() {
    if (this.#busy || this.#processing) return;
    const stops = this.#stops();
    const text = this.field.value;
    if (!stops && !this.#hasInput()) return;
    const pending = { place:this.#place, computer:this.#computer, next:"" };
    this.#busy = pending;
    if (!stops) this.field.value = "";
    this.#show();
    let sent;
    try {
      sent = stops ? (await this.#stop(), { taken:true }) : await this.#send(text);
    } finally {
      if (this.#busy === pending) {
        this.#busy = null;
        if (!stops) this.#finish(pending, text, sent);
        this.#show();
      }
    }
  }

  #finish({ place, computer, next }, text, sent) {
    const stored = this.#drafts.get(computer, place);
    const owned = stored === text || stored === next;
    // T3 removeDraftThreadReferences promotes edits made while the first
    // send was in flight, including when the view has already moved on.
    const target = sent?.session ?? place;
    const result = sent?.taken ? next : [text, next].filter(Boolean).join("\n\n");
    if (owned) {
      if (target !== place) this.#drafts.save(computer, place, "");
      this.#drafts.save(computer, target, result);
    }
    if (this.#computer === computer && this.#place === target) this.field.value = result;
  }
}
