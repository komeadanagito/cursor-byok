//! Holds what is known about the computer and shows it: the conversations, one of them, or why none.
import { workspace, wordmark } from "./workspace.js";
import { WorkspaceHistory, desktopPlace, resolveDesktopPlace, navigation, workspaceShortcut } from "./navigation.js";
import { imageTray, imageWords } from "./images.js";
import { createQueued } from "./queued.js";
import { gitInspector } from "./inspector.js";
import { inlineSuggestions, fileWords } from "./suggestions.js";
import { serializeComposerFileLink } from "./composer-trigger.js";
import { projectFiles } from "./projectFiles.js";
import { palette } from "./palette.js";
import { resolveTimelineIsAtEnd } from "./timeline.js";
import { dockComposer, draftTransition } from "./transition.js";
import { agentLogo, logo } from "./brands.js";
import { Transcript } from "./chat.js";
import { findLabel, threadFind } from "./threadFind.js";
import { Computers, ticketOf } from "./computers.js";
import { Conversations, notice } from "./conversations.js";
import { copy, locale } from "./copy.js";
import { createGitPanel, renderDiffLines } from "./diff.js";
import { Composer, drawAsked, drawChips, drawPanel, drawReadOnly, modeIcon } from "./dock.js";
import { h, icon, redraw } from "./dom.js";
import { feel, feelTouches, setFeel } from "./feel.js";
import { drawLine, drawStretches } from "./line.js";
import { Link } from "./link.js";
import { BrowserPairing, browserMachine, directoryOf } from "./pairing.js";
import { applyChatFrame, resolveAdjacentThreadId, buildThreads, chatState, delivered, workspaceProjects, hostsOf, lineOf, placeName, projectAgents, projectsOf, resolveTheme, scoped, sendingAfter, shownRows, spliceRows, waitingCount, withOpen, workspaceOf, workspaceTheme } from "./model.js";
import { clearAnchored, isDesktopPopover, openAnchored } from "./popover.js";
import { alert, alertOpened, desktop, native, paintBars, scan } from "./native.js";
import { AgentNotifications } from "./notifications.js";
import { Settings } from "./settings.js";
import { Sidebar } from "./sidebar.js";
import { StickyModels } from "./sticky-model.js";
import { drawTune, modelPicker } from "./tune.js";
import { Views } from "./views.js";
import { drawWaiting } from "./waiting.js";

const $ = (id) => document.getElementById(id);
const visits = new WorkspaceHistory();
const LAST_PLACE_KEY = "agent-last-place";
let restoringProjects;
let lastPlace;
function rememberPlace(place, promoted) {
  if (!desktop || place === lastPlace) return;
  lastPlace = place;
  writeStorage(LAST_PLACE_KEY, JSON.stringify(desktopPlace(place, state.overview, promoted)));
}

// Like T3 IndexDraftLanding, let the user's navigation win over a late project snapshot.
function restoreDesktopPlace() {
  if (!desktop || restoringProjects || state.place || !state.online || !state.overview ||
      views.now !== "home" || $("sheet").open) return;
  const remembered = readJson(LAST_PLACE_KEY, null);
  if (!wide.matches && !remembered) return;
  const place = resolveDesktopPlace(state.overview, remembered);
  if (place) selectPlace(place);
}

async function registerProjects() {
  const paths = [...addedProjects];
  const pending = Promise.all(paths.map(path => link.command({ type: "add_project", path })));
  restoringProjects = pending;
  const replies = await pending;
  if (pending !== restoringProjects || !state.online) return;
  restoringProjects = null;
  if (state.overview && !state.place) {
    // An add_project acknowledgement can precede its overview, or have no new one.
    const accepted = replies.filter(reply => reply.type === "done").map(reply => reply.workspace);
    const rejected = new Set(paths.filter((_, index) => replies[index].type === "refused"));
    state.overview.workspaces = workspaceProjects(state.overview.workspaces, accepted)
      .filter(project => !rejected.has(project.id));
    restoreDesktopPlace();
    draw();
  }
}

/** Text that stops for this long is no longer being written. */
const QUIET_MS = 1_000;
const THEME_KEY = "cursor-byok-remote-theme";
const GROUP_KEY = "cursor-byok-remote-group";
const PINNED_KEY = "cursor-byok-remote-pinned";
/** Whose conversations are shown, by computer. */
const SCOPES_KEY = "cursor-byok-remote-scopes";
const FOLDERS_KEY = "cursor-byok-remote-folders";
const wide = matchMedia("(min-width: 760px)");
const lightMedia = matchMedia("(prefers-color-scheme: light)");
const themeColor = $("theme-color");

function readStorage(key, fallback) {
  try {
    const raw = localStorage.getItem(key);
    return raw ?? fallback;
  } catch {
    return fallback;
  }
}

function writeStorage(key, value) {
  try {
    if (value === null || value === undefined) localStorage.removeItem(key);
    else localStorage.setItem(key, value);
  } catch {
    // Ignore storage failures in private browsing.
  }
}

function readJson(key, fallback) {
  try {
    const raw = localStorage.getItem(key);
    return raw ? JSON.parse(raw) : fallback;
  } catch {
    return fallback;
  }
}

function savedGroupBy() {
  const value = readStorage(GROUP_KEY, "project");
  return value === "date" || value === "status" ? value : "project";
}

const state = {
  overview: null,
  online: false,
  /** The computer was asked and has not answered yet. */
  slow: false,
  /** The conversation on screen: `{ session }`, or `{ draft }` for one not begun in that workspace. */
  place: null,
  chat: null,
  rows: [],
  checkpoints: [],
  checkpointRev: -1,
  /** The message on its way to Cursor. */
  sending: null,
  /** When the rows last changed. */
  changed: 0,
  follow: true,
  sidebarCollapsed: readStorage("agent-sidebar-collapsed", "false") === "true",
  theme: workspaceTheme(readStorage(THEME_KEY, null), desktop ? readStorage("cursor-byok.theme", null) : null),
  groupBy: savedGroupBy(),
  pinned: new Set(readJson(PINNED_KEY, [])),
  /** Folders opened or folded by hand. */
  scopes: new Map(readJson(SCOPES_KEY, [])),
  folders: new Map(readJson(FOLDERS_KEY, [])),
};

document.documentElement.lang = locale;

/** Modes and models chosen here; the server forgets them with the connection. */
const picks = new WeakMap();
// Each loopback desktop origin belongs to its own computer, like the composer draft storage.
const stickyModels = desktop ? new StickyModels("desktop", readJson, writeStorage, command => link.command(command)) : null;
/** In the order they take: a model brings what can be set of it. */
const PICKS = ["mode", "model", "context", "effort"];
/** Conversations seen before show at once, until Cursor has sent them again. */
const seen = new Map();
let menuRequest = 0;
let quietTimer;
let drawFrame = 0;
let pendingDraftSend = null;
let activeModelPicker = null;

function scheduleDraw() {
  if (drawFrame) return;
  drawFrame = requestAnimationFrame(() => {
    drawFrame = 0;
    draw();
  });
}

function promoteDraft(place, session) {
  if (!place?.draft || !session || state.place !== place) return;
  pendingDraftSend = null;
  inspector.close();
  state.place = { session };
  visits.replace(state.place);
  rememberPlace(state.place, place);
  picks.set(state.place, picks.get(place) ?? {});
}

function applyTheme() {
  if (state.theme === "auto") delete document.documentElement.dataset.theme;
  else document.documentElement.dataset.theme = state.theme;
  const resolved = resolveTheme(state.theme, lightMedia.matches);
  if (desktop && window.frameElement) window.frameElement.dataset.agentTheme = resolved;
  const ground = getComputedStyle(document.body).getPropertyValue(wide.matches ? "--canvas" : "--ground").trim();
  themeColor?.setAttribute("content", ground);
  paintBars(ground, resolved === "light");
}

let themeTransition;

function setTheme(theme, origin) {
  if (state.theme === theme) return;
  const previous = resolveTheme(state.theme, lightMedia.matches);
  state.theme = theme;
  writeStorage(THEME_KEY, theme);
  const root = document.documentElement;
  const update = () => {
    applyTheme();
    draw();
  };
  themeTransition?.skipTransition();
  if (!origin || previous === resolveTheme(theme, lightMedia.matches) ||
      typeof document.startViewTransition !== "function" ||
      matchMedia("(prefers-reduced-motion: reduce), (prefers-reduced-transparency: reduce)").matches) {
    update();
    return;
  }

  // Match the desktop theme reveal, including the farthest corner in landscape.
  const { x, y } = origin;
  const radius = Math.hypot(Math.max(x, innerWidth - x), Math.max(y, innerHeight - y));
  root.style.setProperty("--theme-x", x + "px");
  root.style.setProperty("--theme-y", y + "px");
  root.style.setProperty("--theme-r", radius + "px");
  root.classList.add("theme-switching");
  try {
    themeTransition = document.startViewTransition(update);
  } catch {
    root.classList.remove("theme-switching");
    update();
    return;
  }
  const transition = themeTransition;
  // A newer selection can skip this snapshot while its update is still pending.
  transition.ready.catch(() => {});
  transition.finished.catch(() => {}).finally(() => {
    if (themeTransition !== transition) return;
    themeTransition = null;
    root.classList.remove("theme-switching");
  });
}

const machine = !native && !desktop ? browserMachine(location) : null;
if (machine) document.head.append(h("link", { rel: "manifest", href: "manifest.webmanifest" }));
function storage(name) {
  try { return window[name]; } catch { return null; }
}
const computers = new Computers(storage("localStorage"), machine);
const directory = machine && directoryOf(location.pathname);
const browserPairing = machine ? new BrowserPairing(computers, machine, storage("sessionStorage")) : null;
const notifications = machine ? new AgentNotifications(machine, id => {
  if (!state.online || computers.current?.id !== machine || !workspaceOf(state.overview?.workspaces, id)) return;
  $("sheet").close();
  select({ id });
}) : null;
const link = new Link(computers, {
  open() {
    state.online = true;
    if (desktop && addedProjects.size) void registerProjects();
    if (state.place) enter();
    draw();
  },
  closed() {
    notifications?.clear();
    Object.assign(state, { online: false, slow: false });
    draw();
  },
  slow(slow) {
    state.slow = slow;
    draw();
  },
  // What was read stays in sight; its light says that the computer is away. A browser's page came from the computer, so only its address could be wrong.
  away: () => native && !state.overview && gate(copy.away, "wifiOff"),
  unpaired(id) {
    clear(id);
    gate(native ? copy.scan : copy.gate, "link");
  },
  expired: () => gate(copy.expired, "link"),
  reply(reply) {
    if (reply.type === "done" && reply.session && pendingDraftSend && state.place === pendingDraftSend.place) {
      promoteDraft(pendingDraftSend.place, reply.session);
    }
  },
  message(message) {
    const leftGate = views.now === "gate";
    if (leftGate) views.reset("home");
    if (message.type === "overview") {
      state.overview = message;
      message.workspaces = workspaceProjects(message.workspaces, []);
      tell();
      void notifications?.notify(message.alerts);
      if (!document.hidden) showOpened();
      restoreDesktopPlace();
      draw();
    } else if (message.type === "chat" && shown(message)) {
      hear(message);
      if (leftGate) draw();
      else scheduleDraw();
    } else {
      draw();
    }
  },
});

/** A message about the conversation left a moment ago is not about this one. */
const shown = ({ session, draft, agent }) => (state.place?.session ? session === state.place.session : session === null && draft !== null && draft === state.place?.draft && (agent ?? "cursor") === (state.place?.agent ?? "cursor"));

function hear(message) {
  stickyModels?.hear(state.place, message);
  const prevOpen = Boolean(state.chat?.open);
  const prevAsked = state.chat?.asked?.length ?? 0;
  const prevRev = state.checkpointRev;
  const next = applyChatFrame(state, message);
  if (next.transient) return;
  // Only what happens in sight is felt, not what an opened conversation brings along.
  if (message.open && prevOpen) {
    if (next.ran && !message.running) feel(message.error === null ? "done" : "warn");
    else if ((message.asked?.length ?? 0) > prevAsked) feel("warn");
  }
  state.rows = next.rows;
  state.chat = next.chat;
  state.sending = next.sending;
  if (message.session && message.open) seen.set(message.session, { chat: state.chat, rows: state.rows });
  state.changed = Date.now();
  clearTimeout(quietTimer);
  if (message.running) quietTimer = setTimeout(scheduleDraw, QUIET_MS);
  const nextRev = message.checkpointRev ?? 0;
  if (message.session && (nextRev !== prevRev || (next.ran && !message.running))) {
    state.checkpointRev = nextRev;
    if (inspector.visible) inspector.refresh();
    else void refreshCheckpoints(message.session);
  }
  tell();
}

async function refreshCheckpoints(sessionId) {
  const reply = await link.command({ type: "checkpoint_list" });
  if (reply.type === "checkpoints" && state.place?.session === sessionId) {
    state.checkpoints = reply.items ?? [];
    draw();
  }
}

/** Shows the message before Cursor has it; gives it back if Cursor does not take it. */
async function send(text) {
  stickyModels?.cancel();
  completions.close();
  const { place } = state;
  const sending = sendingAfter(state.rows, text);
  if (attachments.count) sending.images = attachments.count;
  const docking = dockComposer($("chat"), () => {
    if (state.place !== place) return;
    Object.assign(state, { sending, follow: true });
    draw();
  });
  if (docking) await docking;
  // A view transition snapshots asynchronously. Never send into a newly opened chat.
  if (state.place !== place) return { taken:false, here:false };
  const pendingDraft = place?.draft ? { place } : null;
  if (pendingDraft) pendingDraftSend = pendingDraft;
  let reply;
  try {
    reply = await run({ type: "send", text });
  } finally {
    if (pendingDraftSend === pendingDraft) pendingDraftSend = null;
  }
  if (reply.queued && state.sending === sending) {
    state.sending = null;
    draw();
  }
  if (reply.type !== "refused") {
    sending.acked = true;
    return { taken: true, session: reply.session };
  }
  // Elsewhere by now: its text waits in the conversation it was for.
  const here = state.sending === sending;
  if (here) state.sending = null;
  draw();
  return { taken: false, here };
}

function enter() {
  const { place } = state;
  rememberPlace(place);
  link.tell(
    place.session
      ? { attach: place.session }
      : {
          draft: place.agent
            ? {
                workspace: place.draft,
                agent: place.agent,
                ...(place.worktree ? { worktree: true } : null),
                ...(place.branch ? { branch: place.branch } : null),
              }
            : place.draft,
        },
  );
  const picked = picks.get(place) ?? {};
  void stickyModels?.enter(place, picked);
  for (const kind of PICKS) if (picked[kind]) link.command({ type: "pick", kind, id: picked[kind] });
}

const run = async (command) => {
  const { place } = state;
  const reply = command.type === "send"
    ? await attachments.send(command.text, request => link.command(request), () => state.place === place)
    : await link.command(command);
  if (reply.type === "refused") {
    feel("warn");
    toast(reply.message || (copy.refused[reply.code] ?? copy.refused.failed));
  }
  // The first message made a conversation of the draft.
  if (command.type === "send" && place?.draft && reply.session && state.place === place) {
    promoteDraft(place, reply.session);
    draw();
  }
  return reply;
};

/** Kept up to date while its sheet is open. */
const stretches = h("div", { class: "stretches" });
const tuning = h("div", { class: "tune" });
const scroller = $("scroll");
const find = threadFind(scroller, $("transcript"));
const transcript = new Transcript($("transcript"), {
  onPreview: previewFile,
  onCheckpointDiff: openCheckpointDiff,
  onCheckpointRevert: openCheckpointRevert,
});

async function previewFile(path) {
  const url = `api/file?path=${encodeURIComponent(path)}`;
  const title = path.split(/[\\/]/).pop() || path;
  const loading = h("pre", { class: "output file-content" }, copy.loadingFile);
  openSheet(title, loading);
  const headers = desktop ? {} : { Authorization: `Bearer ${computers.current?.token}` };
  const reply = await fetch(url, { headers, redirect: "error" }).catch(() => null);
  if (!reply?.ok) {
    loading.textContent = copy.fileMissing;
    return;
  }
  const type = reply.headers.get("content-type") ?? "";
  if (type.startsWith("image/")) {
    const image = h("img", { class: "file-image", alt: title });
    const source = URL.createObjectURL(await reply.blob());
    image.onload = image.onerror = () => URL.revokeObjectURL(source);
    image.src = source;
    loading.replaceWith(image);
    return;
  }
  loading.textContent = await reply.text();
}
const composer = new Composer($("composer"), send, () => run({ type: "stop" }),
  storage(desktop ? "localStorage" : "sessionStorage"));
if (stickyModels) composer.field.addEventListener("input", () => stickyModels.cancel());

const attachments = imageTray({
  root:$("attachments"), form:$("composer"), composer, openSheet, inform:toast,
});
const queued = createQueued($("queued"), {
  request: (command) => link.command(command),
  inform: toast,
  recover(sessionId, text) {
    if (state.place?.session !== sessionId || composer.field.value.trim()) return false;
    composer.setDraft(text);
    return true;
  },
});

function insertText(text) {
  const field = composer.field;
  const start = field.selectionStart;
  const pad = start && !/\s/.test(field.value[start-1]) ? " " : "";
  field.focus();
  field.setRangeText(pad + text, start, field.selectionEnd, "end");
  field.dispatchEvent(new Event("input",{bubbles:true}));
}

const projectRequest = command => link.command(command);
const files = projectFiles({
  dialog:$("sheet"), openSheet, request:projectRequest, current:() => state.place,
  attach: item => insertText(serializeComposerFileLink(item.path) + " "),
});
const completions = inlineSuggestions($("suggestions"), composer.field, {
  request:projectRequest, preview:files.preview,
  active:() => Boolean(state.place && state.chat?.open && !state.chat.readOnly),
  command(id) {
    if (id === "clear") begin(here(),state.chat?.agent);
    else if (id === "model" || id === "mode") void menu(id);
    else if (id === "diff") openGitSheet();
    else {
      const standard = { cursor:"agent",codex:"on-request" }[state.chat?.agent] ?? "default";
      void menu("mode",id === "default" ? standard : id);
    }
  },
});

function composerMenu(anchor) {
  sheet(fileWords.add, [
    ...(state.chat?.agent && state.chat.agent !== "cursor"
      ? [{ label:imageWords.add, mark:icon("image"), pick:attachments.pick }] : []),
    { label:fileWords.file, mark:icon("folder"), pick:files.open },
  ], { anchor, side: "top", align: "start" });
}

function open(place, navigating = false) {
  find.close();
  completions.close();
  inspector.close();
  if (!navigating) visits.visit(place);
  const known = seen.get(place.session);
  Object.assign(state, { place, chat: known?.chat ?? null, rows: known?.rows ?? [], checkpoints: [], checkpointRev: -1, sending: null, follow: true });
  transcript.forget();
  enter();
  if (place.session && state.online) void refreshCheckpoints(place.session);
}

function select({ id }) {
  selectPlace({ session:id });
}

function selectPlace(place) {
  if (place.draft || place.session !== state.place?.session) open(place);
  if (views.now === "chat") draw();
  else views.go("chat");
}

const here = () => state.place?.draft ?? workspaceOf(state.overview?.workspaces, state.place?.session)?.id;

const addedProjects = new Set(desktop ? readJson("agent-projects", []) : []);
async function addProject(path, form, agent) {
  const reply = await link.command(agent ? { type: "start_scratch" } : { type: "add_project", path });
  if (form && (!form.isConnected || !$("sheet").open)) return;
  if (reply.type !== "done") {
    const reason = reply.code === "offline" ? copy.offline : agent ? copy.scratchFailed : copy.invalidProject;
    if (form) return reason;
    toast(reason);
    return;
  }
  if (form) $("sheet").close();
  if (!state.overview) return;
  if (desktop) {
    addedProjects.add(reply.workspace);
    writeStorage("agent-projects", JSON.stringify([...addedProjects]));
  }
  desk.reset();
  if (scopeNow() !== "all" && !desktop) setScope("all");
  state.overview.workspaces = workspaceProjects(state.overview.workspaces, [reply.workspace]);
  draw();
  begin(reply.workspace, agent);
}

function chooseAgent(choices, pick, anchor = null) {
  if (!choices.length) return toast(copy.noAgent);
  if (choices.length === 1) return pick(choices[0]);
  sheet(copy.newChatWith, choices.map((id) => ({ label: copy.agents[id], mark: agentLogo(id), pick: () => pick(id) })),
    anchor ? { anchor, side: "top", align: "start" } : undefined);
}

function startScratch() {
  chooseAgent(projectAgents(state.overview, null), (agent) => addProject(null, null, agent));
}

/** Where it begins is asked for only when that is not plain. */
function begin(workspace, agent) {
  const projects = projectsOf(state.overview?.workspaces);
  const project = projects.find(({ id }) => id === workspace) ?? (projects.length === 1 ? projects[0] : null);
  if (!project) {
    if (projects.length) sheet(copy.newChatIn, projects.map(({ id, title }) => ({ label: title, pick: () => begin(id, agent) })));
    return;
  }
  if (!agent) {
    const choices = projectAgents(state.overview, project.id);
    if (!wide.matches || !choices.length) return chooseAgent(choices, (id) => begin(project.id, id));
    const current = state.chat?.agent ?? state.place?.agent;
    agent = choices.includes(current) ? current : choices[0];
  }
  if (state.place?.draft !== project.id || state.place?.agent !== agent) open({ draft: project.id, agent });
  views.go("chat");
  draw();
}

const views = new Views((view) => {
  if (view !== "chat") find.close();
  if (view === "settings") { inspector.close(); settings.opened(); }
  draw();
}, { desktop });

function chatNotice(listed) {
  const { overview, place, chat, rows, sending } = state;
  if (!place) return [copy.choose, "folder"];
  if (rows.length || sending) return null;
  if (overview && !overview.reachable) return [copy.unreachable, "wifiOff"];
  if (!chat?.open) return place.session && overview && !listed ? [copy.lost, "wifiOff"] : [[copy.opening], null];
  return wide.matches && place.draft ? null : [copy.emptyChat, "chat"];
}

function drawStatusBar(workspace, told, worktree) {
  const bar = $("statusbar");
  bar.hidden = !workspace;
  if (!workspace) return;
  const mode = state.chat?.mode;
  redraw($("status-left"), JSON.stringify([placeName(workspace), worktree]), () => [
    worktree ? h("button", { type: "button", class: "status-project", onclick: (e) => openWorktreeSheet(e.currentTarget) },
      icon(worktree.enabled ? "branch" : "folder"),
      h("span", {}, worktree.enabled ? copy.git.worktreeOn(worktree.branch) : copy.checkout))
      : h("span", { class: "status-project" }, icon("folder"), h("span", {}, placeName(workspace)))]);
  redraw($("status-right"), JSON.stringify([told, mode]), () => [
    told !== "idle" ? h("span", { class: "status-pill", "data-state": told }, h("span", { class: "state", "data-state": told }), h("span", {}, copy.state[told] ?? copy.offline)) : null,
    mode ? h("button", { type: "button", class: "status-project", onclick: (e) => menu("mode", null, e.currentTarget) }, icon(modeIcon(mode)), copy.modes[mode] ?? mode) : null,
  ]);
}

const actions = {
  onSelectThread: select,
  onNewChat: (workspace = here()) => begin(workspace),
  onSettings: () => views.go("settings"),
  onGrouping: (anchor = null) =>
    sheet(copy.grouping, Object.entries(copy.groupOption).map(([mode, label]) => ({
      label,
      current: mode === state.groupBy,
      pick: () => {
        state.groupBy = mode;
        writeStorage(GROUP_KEY, mode);
        draw();
      },
    })), anchor instanceof Element ? { anchor, side: "bottom", align: "start" } : undefined),
  onFold: (folder, open) => {
    state.folders.set(folder, open);
    writeStorage(FOLDERS_KEY, JSON.stringify([...state.folders]));
    draw();
  },
  onTogglePin: (session) => {
    if (!state.pinned.delete(session)) state.pinned.add(session);
    writeStorage(PINNED_KEY, JSON.stringify([...state.pinned]));
    draw();
  },
  onThreadMenu: (item, point = null) => {
    if (!point) feel("hold");
    const canHandoff = !item.readOnly && projectAgents(state.overview, item.workspace).length > 0;
    const menuItems = [
      { label: copy.open, mark: icon("chat"), pick: () => select(item) },
      { label: item.pinned ? copy.unpin : copy.pin, mark: icon("pin"), pick: () => actions.onTogglePin(item.id) },
      ...(canHandoff ? [{
        label: copy.handoff.title,
        mark: icon("handoff"),
        pick: () => {
          if (state.place?.session !== item.id) select(item);
          openHandoffSheet();
        },
      }] : []),
    ];
    sheet(item.label || copy.untitled, menuItems, point ? { anchor: point, side: "bottom", align: "start" } : undefined);
  },
};
const sidebar = new Sidebar($("sidebar"), actions);
const conversations = new Conversations(actions);
function pickProject(anchor = null) {
  sheet(copy.newChatIn, [
    ...projectsOf(state.overview?.workspaces).map(({ id, title }) => ({
      label:title, mark:icon("folder"), current:here() === id, pick:() => begin(id),
    })),
    {label:copy.addProject, mark:icon("plus"), pick:desk.choose},
  ], anchor instanceof Element ? { anchor, side: "bottom", align: "start" } : undefined);
}

function collapse(collapsed) {
  state.sidebarCollapsed = collapsed;
  writeStorage("agent-sidebar-collapsed", String(collapsed));
  draw();
  inspector.present();
}

function openCommands() {
  if (!state.overview) return;
  const projects = projectsOf(state.overview.workspaces);
  const mod = /Mac/.test(navigator.platform) ? "⌘" : "Ctrl";
  palette({
    actions: [
      projects.length > 0 && {title:copy.newChat, glyph:"compose", detail:`${mod} N`, run: () => begin(here())},
      {title:copy.addProject, glyph:"plus", run:desk.choose},
      {title:copy.scratch, glyph:"chat", run:startScratch},
      wide.matches && {title:copy.toggleSidebar, glyph:"sidebar", detail:`${mod} B`, run:() => collapse(!state.sidebarCollapsed)},
      {title:copy.grouping, glyph:"sortGroup", run:actions.onGrouping},
      state.place?.session && {title:findLabel, glyph:"search", detail:`${mod} F`, run:find.open},
      state.chat?.open && !state.chat.readOnly && {title:fileWords.file, glyph:"folder",detail:`${mod} P`,run:files.open},
      state.place && !state.chat?.readOnly && {title:copy.git.title, glyph:"diff", run:openGitSheet},
      {title:copy.settings, glyph:"gear", run:actions.onSettings},
    ],
    projects, threads:buildThreads(state.overview.workspaces,{current:state.place?.session}),
    chooseProject:begin, select, dialog:$("sheet"), openSheet,
  });
}

const desk = workspace({ wide, add: addProject, scratch: startScratch, draw, openSheet, chooseProject:pickProject, commands:openCommands });
const exists = place => place.session ? workspaceOf(state.overview?.workspaces, place.session)
  : state.overview?.workspaces.some(({id}) => id === place.draft) && projectAgents(state.overview, place.draft).includes(place.agent);
function navigate(direction) {
  const place = visits.move(direction, exists);
  if (!place) return;
  open(place, true);
  if (views.now === "chat") draw();
  else views.go("chat");
}
const updateNavigation = navigation({
  wide, collapse, move:navigate, history:visits, present:exists,
  width:Number(readStorage("agent-sidebar-width", null)),
  save: width => {
    writeStorage("agent-sidebar-width", String(width));
    inspector.present();
  },
});
const inspector = gitInspector($("git-btn"), $("sheet"), {
  openSheet,
  width:readJson("agent-panel-width",null),
  save: value => writeStorage("agent-panel-width", value === null ? null : String(value)),
});
const host = () => (wide.matches ? sidebar.body : $("home-lists")).append(conversations.root);
// T3 Code Sidebar.tsx handles traversal before the focused composer consumes Tab.
window.addEventListener("keydown", (event) => {
  if (views.now === "settings" || views.now === "gate") return;
  if (!$("sheet").open && find.escape(event)) return;
  const direction = workspaceShortcut(event, /Mac/.test(navigator.platform));
  if (!direction || (event.key === "Tab" && !desktop)) return;
  if ($("sheet").open) {
    if ((direction === "palette" && $("sheet").querySelector(".command-palette")) ||
        (direction === "files" && $("sheet").querySelector(".file-picker"))) {
      event.preventDefault();
      $("sheet").close();
    }
    return;
  }
  if (direction === "find") {
    if (state.place?.session && (wide.matches || views.now === "chat")) {
      event.preventDefault();
      find.open();
    }
    return;
  }
  if (direction !== "previous" && direction !== "next") {
    if (!wide.matches && direction !== "palette" && direction !== "files") return;
    if (direction === "files" && (!state.chat?.open || state.chat.readOnly)) return;
    event.preventDefault();
    if (direction === "sidebar") collapse(!state.sidebarCollapsed);
    else if (direction === "palette") openCommands();
    else if (direction === "files") files.open();
    else if (direction === "panel") { if (!$("git-btn").hidden) openGitSheet(); }
    else if (direction === "maximize") inspector.maximize();
    else if (direction === "scratch") startScratch();
    else if (direction === "new") state.overview?.workspaces.length ? begin(here()) : startScratch();
    else navigate(direction);
    return;
  }
  const rows = conversations.root.querySelectorAll(".folder-fold:not([inert]) .thread-row");
  const id = resolveAdjacentThreadId({
    threadIds: Array.from(rows, (row) => row.dataset.session),
    currentThreadId: state.place?.session ?? null,
    direction,
  });
  if (!id) return;
  event.preventDefault();
  event.stopPropagation();
  select({ id });
}, true);
wide.addEventListener("change", host);
host();
const settings = new Settings($("settings-body"), {
  notifications,
  onTheme: setTheme,
  onFeel: (name, on) => {
    setFeel(name, on);
    draw();
  },
  onComputer: turn,
  directory,
  onPair: look,
  onLeave: () => {
    const id = computers.current?.id;
    link.leave();
    clear(id);
    if (native && computers.current) turn(computers.current.id, true);
    else gate(native ? copy.scan : copy.gate, "link");
  },
});

/** Nothing of one computer is shown as another's. */
function clear(revoked) {
  notifications?.clear(Boolean(revoked));
  touched = null;
  clearTimeout(toastTimer);
  $("toast").textContent = "";
  $("sheet").close();
  $("sheet").replaceChildren();
  completions.close();
  queued.clear();
  attachments.clear();
  composer.reset(revoked);
  Object.assign(state, { overview: null, online: false, slow: false, place: null, chat: null, rows: [], checkpoints: [], checkpointRev: -1, sending: null });
  alert(null);
  desk.reset();
  seen.clear();
  visits.clear();
  inspector.close();
  menuRequest++;
}

function turn(id, anew = false) {
  if (id === computers.current?.id && !anew) return;
  clear();
  views.reset("home");
  link.choose(id);
  draw();
}

function setScope(scope) {
  state.scopes.set(computers.current.id, scope);
  writeStorage(SCOPES_KEY, JSON.stringify([...state.scopes]));
  draw();
}

/** Whose conversations, and of which computer. */
function chooseScope() {
  const now = scopeNow();
  const scopes = ["all", "local", ...hostsOf(state.overview?.workspaces)];
  const others = native ? [{ title: copy.computer, items: [...computers.list.map(({ id, name }) => ({ label: name ?? copy.computer, mark: icon("monitor"), current: id === computers.current?.id, pick: () => turn(id) })), { label: copy.addComputer, mark: icon("plus"), pick: look }] }] : [];
  sheets(copy.scope, [{ items: scopes.map((scope) => ({ label: copy.scopes[scope] ?? scope, mark: icon({ all: "layers", local: "folder" }[scope] ?? "remote"), current: scope === now, pick: () => setScope(scope) })) }, ...others]);
}

/** A host that has no conversations any more is not waited for. */
function scopeNow() {
  const scope = state.scopes.get(computers.current?.id) ?? "all";
  return scope === "local" || hostsOf(state.overview?.workspaces).includes(scope) ? scope : "all";
}

function draw() {
  if (drawFrame) {
    cancelAnimationFrame(drawFrame);
    drawFrame = 0;
  }
  const { overview, online, place, chat, sidebarCollapsed, groupBy, pinned, folders } = state;
  if (!place?.session) find.close();
  document.body.dataset.sidebar = sidebarCollapsed ? "collapsed" : "open";
  const waiting = waitingCount(overview?.workspaces);
  document.title = waiting ? `(${waiting}) QueryOne Remote` : "QueryOne Remote";
  const connection = {
    told: online ? (waiting ? "waiting" : "online") : "offline",
    status: online ? (waiting ? copy.waitingTitle(waiting) : copy.nothingWaiting) : overview ? copy.offline : copy.connecting,
  };
  const scope = scopeNow();
  const within = overview && { ...overview, workspaces: scoped(overview.workspaces, scope) };
  desk.update(place, overview, online);
  updateNavigation(sidebarCollapsed);
  if (within) within.workspaces = desk.filter(within.workspaces);
  const threads = buildThreads(within?.workspaces, { current: place?.session, open: chat, pinned });
  sidebar.draw({ overview, online, ...connection });
  const places = new Set(within?.workspaces.map(({ id }) => id));
  conversations.draw({ empty: overview?.workspaces.length ? copy.noMatches : copy.noProjects, overview: within, current: place?.session, groupBy, folders, threads: threads.filter(({ workspace }) => places.has(workspace)) });
  $("home-title").textContent = scope === "all" ? copy.homeTab : (copy.scopes[scope] ?? scope);
  $("home-computer").textContent = computers.current?.name ?? "";
  const line = lineOf({ online, known: Boolean(overview), slow: state.slow, reachable: overview?.reachable, chat });
  document.body.dataset.line = line.now;
  for (const id of ["line", "home-line"]) drawLine($(id), line);
  drawStretches(stretches, line, !native || Boolean(ticketOf(computers.current?.link)?.relay));
  drawTune(tuning, chat?.tuning, tune);
  activeModelPicker?.reposition?.();
  drawWaiting($("home-waiting"), threads, actions);
  const projects = projectsOf(overview?.workspaces);
  $("home-new").hidden = !projects.length;
  $("home-group").hidden = !overview?.workspaces.length;
  $("tabs").style.setProperty("--at", document.body.dataset.tab === "home" ? 0 : 1);
  for (const tab of $("tabs").children) tab.setAttribute("aria-current", String(tab.dataset.tab === document.body.dataset.tab));
  if (views.now === "settings") settings.draw(state, computers);
  const workspace = overview?.workspaces.find((item) => item.id === here());
  const listed = workspace?.chats.find((item) => item.id === place?.session);
  const reachable = online && Boolean(overview?.reachable);
  const told = reachable ? (chat ? chatState(chat) : (listed?.state ?? "idle")) : "offline";
  // The project segment opens a new draft in that project; #chats opens the Thread Action Menu.
  const agentName = copy.agents[chat?.agent ?? place?.agent ?? listed?.agent];
  const title = listed?.label || (place?.draft ? copy.newChat : copy.untitled);
  $("name").textContent = !place ? "" : wide.matches ? title : [agentName, title].filter(Boolean).join(" · ");
  $("title").textContent = workspace ? placeName(workspace) : "";
  $("project-crumb").hidden = !workspace;
  $("project-crumb").disabled = !workspace || Boolean(workspace.host);
  $("project-crumb").title = workspace ? `${copy.newChat}: ${placeName(workspace)}` : "";
  $("crumb-sep").hidden = !workspace || !place;
  // The light on the other side tells what is wrong with the connection.
  $("state").dataset.state = place && reachable ? told : "";
  $("state").textContent = copy.state[told] ?? "";
  $("chats").disabled = !place || (!workspace?.chats.length && !place?.session && !handoffTargets().length);
  $("new").hidden = !projects.length;
  $("git-btn").hidden = !place || Boolean(chat?.readOnly);
  $("handoff-btn").hidden = true;

  const wording = chatNotice(listed);
  $("notice").hidden = !wording;
  if (wording) $("notice").replaceChildren(notice(...wording));
  const following = state.follow && !find.hasMatch();
  transcript.draw(shownRows(state.rows, chat, state.sending, Date.now() - state.changed >= QUIET_MS, line), state.checkpoints, { running: Boolean(chat?.running) });
  if (find.hasMatch()) state.follow = resolveTimelineIsAtEnd(scroller);
  $("latest").hidden = !chat || state.follow;

  $("dock").hidden = !chat?.open || !overview?.reachable;
  const animate = draftTransition($("chat"), $("composer"), Boolean(place?.draft && !state.sending && !state.rows.length && !chat?.running && !$("dock").hidden), Boolean(state.sending));
  queued.draw(place?.session, chat);
  drawAsked($("asked"), chat, run);
  drawPanel($("panel"), chat);
  const draftWorktree =
    place?.draft && place?.agent && place.agent !== "cursor"
      ? { enabled: Boolean(place.worktree), branch: place.branch ?? "" }
      : null;
  drawChips($("chips"), chat, {
    wide: wide.matches,
    add:composerMenu, addLabel:fileWords.add,
    expanded:$("sheet").open && Boolean($("sheet").querySelector(".model-picker")),
    menu,
    tune: () => openSheet(chat.model || copy.model, tuning),
    worktree: draftWorktree,
    onWorktree: openWorktreeSheet,
    onAgent: place?.draft && projectAgents(overview, place.draft).length > 1
      ? (anchor) => chooseAgent(projectAgents(state.overview, here()), (id) => begin(here(), id), anchor)
      : null,
  });
  drawReadOnly($("read-only"), chat);
  $("composer").hidden = Boolean(chat?.readOnly);
  drawStatusBar(workspace, told, draftWorktree);
  composer.update(place?.session ?? (place?.draft ? `draft ${place.draft}` : null), Boolean(chat?.running),
    desktop ? "desktop" : computers.current?.id ?? null);
  attachments.update(place,chat?.agent ?? place?.agent);
  if (following) scroller.scrollTop = scroller.scrollHeight;
  animate?.();
}

/** What the phone is told; the open conversation by its own stream, which is up to date. */
function tell() {
  const { overview, place, chat } = state;
  if (!overview) return;
  alert(withOpen(overview.workspaces, place?.session && chat?.open ? { id: place.session, state: chatState(chat) } : null));
}

/** A touched alert brings its conversation, once the computer has told of it. */
let touched = null;
function showOpened() {
  touched = alertOpened() ?? touched;
  if (!touched || !workspaceOf(state.overview?.workspaces, touched)) return;
  select({ id: touched });
  touched = null;
}

// ---- sheets & anchored popovers

function openSheet(title, content, { wide: wideSheet = false, anchor = null, side = "bottom", align = "start", menu: isMenu = false, onOutsideTrigger = null } = {}) {
  const dialog = $("sheet");
  if (inspector.sheetContent && dialog.contains(inspector.sheetContent) && content !== inspector.sheetContent) inspector.close();
  if (dialog.open) dialog.close();
  if (anchor && isDesktopPopover(wide)) {
    dialog.setAttribute("aria-label", title);
    if (isMenu) {
      dialog.replaceChildren(content);
    } else {
      dialog.replaceChildren(h("div", { class: "sheet-head" }, h("h2", {}, title), h("button", { type: "button", class: "plain", "aria-label": copy.close, onclick: () => dialog.close() }, icon("cross"))), content);
    }
    return openAnchored(dialog, anchor, { side, align, menu: isMenu, onOutsideTrigger });
  }
  clearAnchored(dialog);
  dialog.removeAttribute("aria-label");
  if (wideSheet) dialog.dataset.wide = "true";
  else delete dialog.dataset.wide;
  dialog.replaceChildren(h("div", { class: "sheet-head" }, h("h2", {}, title), h("button", { type: "button", class: "plain", "aria-label": copy.close, onclick: () => dialog.close() }, icon("cross"))), content);
  if (!dialog.open) dialog.showModal();
  return null;
}

function openGitSheet() {
  if (inspector.visible) return inspector.close(true);
  const place = state.place;
  const panel = createGitPanel({
    run: command => state.place === place ? run(command) : Promise.resolve({type:"refused",code:"gone"}),
    onToast: toast,
    initialCheckpoints: state.checkpoints,
    onStatusUpdate: (_status, checkpoints) => {
      if (checkpoints && state.place === place && inspector.sheetContent === panel.root) {
        state.checkpoints = checkpoints;
        draw();
      }
    },
    onCheckpointDiff: openCheckpointDiff,
    onCheckpointRevert: openCheckpointRevert,
    onWorktreeRemoved: () => {
      if (state.place !== place) return;
      inspector.close();
      $("sheet").close();
      state.place = null;
      state.chat = null;
      state.rows = [];
      state.checkpoints = [];
      views.reset("home");
      draw();
    },
  });
  inspector.show(panel);
}

async function openCheckpointDiff(cp) {
  const body = h("div", { class: "git-panel" }, h("p", { class: "git-empty" }, copy.loadingFile));
  openSheet(`${copy.checkpoint.turnLabel(cp.seq)} · ${copy.checkpoint.viewDiff}`, body, { wide: true });
  const reply = await run({ type: "checkpoint_diff", id: cp.id });
  if (reply.type !== "checkpoint_diff") {
    body.replaceChildren(h("p", { class: "git-empty" }, reply.message || copy.refused.failed));
    return;
  }
  const wrap = h(
    "div",
    { class: "git-diff-wrap" },
    renderDiffLines(reply.diff),
    reply.truncated ? h("p", { class: "git-truncated" }, copy.git.truncated) : null,
  );
  const actionsBar = h(
    "div",
    { class: "cp-actions" },
    h(
      "button",
      {
        type: "button",
        class: "git-commit-btn",
        onclick: () => openCheckpointRevert(cp),
      },
      copy.checkpoint.revertBefore,
    ),
  );
  body.replaceChildren(cp.prompt ? h("p", { class: "cp-prompt" }, cp.prompt) : null, wrap, actionsBar);
}

function openCheckpointRevert(cp) {
  const runRevert = async (target, editPrompt) => {
    $("sheet").close();
    const reply = await run({ type: "checkpoint_revert", id: cp.id, target });
    if (reply.type === "checkpoint_reverted") {
      feel("done");
      toast(target === "after" ? copy.checkpoint.restoredAfter(cp.seq) : copy.checkpoint.reverted(cp.seq));
      if (editPrompt && (reply.prompt || cp.prompt)) {
        composer.setDraft(reply.prompt || cp.prompt);
      }
      if (state.place?.session) void refreshCheckpoints(state.place.session);
    }
  };
  const body = h(
    "div",
    { class: "wt-form" },
    h("p", { class: "cp-confirm-note" }, copy.checkpoint.confirmNote),
    cp.prompt ? h("p", { class: "cp-prompt" }, cp.prompt) : null,
    h(
      "button",
      { type: "button", class: "git-commit-btn", onclick: () => runRevert("before", false) },
      copy.checkpoint.revertBefore,
    ),
    h(
      "button",
      { type: "button", class: "git-commit-btn secondary", onclick: () => runRevert("before", true) },
      copy.checkpoint.revertAndEdit,
    ),
    cp.afterRef
      ? h(
          "button",
          { type: "button", class: "git-action-btn", onclick: () => runRevert("after", false) },
          copy.checkpoint.revertAfter,
        )
      : null,
  );
  openSheet(copy.checkpoint.confirmTitle(cp.seq), body);
}

function handoffTargets() {
  return projectAgents(state.overview, here());
}

function openHandoffSheet() {
  const targets = handoffTargets();
  if (!targets.length) {
    toast(copy.handoff.noTargets);
    return;
  }
  const currentAgent = state.chat?.agent ?? state.place?.agent ?? "cursor";
  let selected = targets.find((id) => id !== currentAgent) ?? targets[0];
  let note = "";
  let busy = false;

  const buttons = targets.map((id) => {
    const btn = h(
      "button",
      {
        type: "button",
        class: "handoff-agent-btn",
        "aria-pressed": String(id === selected),
        onclick: () => {
          selected = id;
          buttons.forEach((other, idx) => other.setAttribute("aria-pressed", String(targets[idx] === selected)));
        },
      },
      agentLogo(id), copy.agents[id],
    );
    return btn;
  });

  const noteInput = h("textarea", {
    class: "handoff-note",
    rows: "2",
    placeholder: copy.handoff.notePlaceholder,
    oninput: (e) => (note = e.target.value),
  });

  const submit = async (execute) => {
    if (busy) return;
    busy = true;
    runBtn.disabled = true;
    draftBtn.disabled = true;
    const reply = await run({
      type: "handoff",
      target_agent: selected,
      note: note.trim() || null,
      execute,
    });
    busy = false;
    runBtn.disabled = false;
    draftBtn.disabled = false;
    if (reply.type === "handoff_prepared") {
      $("sheet").close();
      Object.assign(state, {
        place: { draft: reply.workspace, agent: reply.agent },
        chat: null,
        rows: [],
        checkpoints: [],
        checkpointRev: -1,
        sending: null,
        follow: true,
      });
      transcript.forget();
      enter();
      draw();
      composer.setDraft(reply.prompt ?? "");
      toast(copy.handoff.prepared(copy.agents?.[reply.agent] ?? reply.agent));
    } else if (reply.type === "handoff_done") {
      $("sheet").close();
      Object.assign(state, {
        place: { session: reply.session },
        chat: null,
        rows: [],
        checkpoints: [],
        checkpointRev: -1,
        sending: null,
        follow: true,
      });
      transcript.forget();
      enter();
      draw();
      toast(copy.handoff.started(copy.agents?.[reply.agent] ?? reply.agent));
    }
  };

  const runBtn = h("button", { type: "button", class: "git-commit-btn", onclick: () => submit(true) }, copy.handoff.runNow);
  const draftBtn = h("button", { type: "button", class: "git-commit-btn secondary", onclick: () => submit(false) }, copy.handoff.prepareDraft);

  const body = h(
    "div",
    { class: "wt-form" },
    h("p", { class: "cp-confirm-note" }, copy.handoff.desc),
    h("div", { class: "handoff-agents" }, buttons),
    noteInput,
    h("div", { class: "git-commit-actions" }, runBtn, draftBtn),
  );
  openSheet(copy.handoff.title, body);
}

function openWorktreeSheet(anchor = null) {
  const { place } = state;
  if (!place?.draft || !place.agent || place.agent === "cursor") return;
  let enabled = Boolean(place.worktree);
  let branch = place.branch ?? "";
  const checkbox = h("input", {
    type: "checkbox",
    checked: enabled,
    onchange: (e) => {
      enabled = e.target.checked;
      branchInput.disabled = !enabled;
    },
  });
  const branchInput = h("input", {
    type: "text",
    class: "git-commit-input",
    placeholder: copy.git.worktreeBranchPlaceholder,
    value: branch,
    disabled: !enabled,
    oninput: (e) => (branch = e.target.value),
  });
  const form = h(
    "form",
    {
      class: "wt-form",
      onsubmit: (e) => {
        e.preventDefault();
        place.worktree = enabled;
        place.branch = enabled && branch.trim() ? branch.trim() : null;
        $("sheet").close();
        enter();
        draw();
      },
    },
    h("label", { class: "wt-toggle" }, checkbox, h("span", {}, copy.git.worktreeToggle)),
    branchInput,
    h("button", { type: "submit", class: "git-commit-btn" }, copy.git.worktreeApply),
  );
  openSheet(copy.git.worktreeTitle, form, anchor instanceof Element ? { anchor, side: "top", align: "start" } : undefined);
}

const sheet = (title, items, opts) => sheets(title, [{ items }], opts);

function sheets(title, groups, opts = {}) {
  const item = ({ label, mark, current, pick }) => h("button", { type: "button", "aria-current": current ? "true" : undefined, onclick: () => ($("sheet").close(), pick()) }, mark, h("span", {}, label), current ? icon("check") : null);
  const content = h("div", {}, groups.filter(g => g.items.length).map(({ title: of, items }) => [of ? h("h3", {}, of) : null, h("div", { class: "sheet-items" }, items.map(item))]).flat());
  openSheet(title, content, opts?.anchor ? { ...opts, menu: true } : undefined);
}

async function menu(kind, selected, anchor = null) {
  const { place } = state;
  const dialog = $("sheet");
  if (kind === "model" && !selected) {
    if (dialog.open && activeModelPicker) {
      if (activeModelPicker.justPicked) {
        activeModelPicker.justPicked = false;
        activeModelPicker.reposition?.();
        return;
      }
      dialog.close();
      return;
    }
  }
  const request = ++menuRequest;
  const reply = await run({ type: "menu", kind });
  if (request !== menuRequest || state.place !== place || reply.type !== "menu") return;
  if (!reply.items.length) {
    if (kind !== "model") return toast(copy.refused.gone);
    const help = copy.modelHelp[state.chat?.agent ?? place.agent ?? "cursor"];
    if (!tuning.childElementCount) return toast(help);
    return openSheet(copy.model, h("div", {}, h("p", { class: "git-empty" }, help), tuning));
  }
  const now = kind === "model" ? state.chat?.modelId : state.chat?.mode;
  const pick = async (id) => {
    if (state.place !== place) return;
    const workspace = here();
    const agent = state.chat?.agent ?? place.agent ?? "cursor";
    if (kind === "model") stickyModels?.cancel();
    const taken = await run({ type: "pick", kind, id });
    if (taken.type !== "done") return;
    const { context, effort, ...rest } = picks.get(place) ?? {};
    // Another model may not have what was set of the one before.
    picks.set(place, kind === "model" && rest.model !== id ? { ...rest, model: id } : { ...picks.get(place), [kind]: id });
    if (kind === "model") stickyModels?.save(workspace, agent, id, picks.get(place));
  };
  if (selected) {
    if (!reply.items.some(item => item.id === selected)) return toast(copy.refused.gone);
    return pick(selected);
  }
  if (kind === "model") {
    const trigger = anchor instanceof Element ? anchor : $("chips").querySelector(".chip-model");
    if (!trigger || dialog.open) return;
    const desktopDocked = isDesktopPopover(wide);
    const session = { justPicked: false, reposition: null };
    const onPickModel = async (id) => {
      if (!desktopDocked) {
        dialog.close();
        void pick(id);
        return;
      }
      session.justPicked = true;
      content.setCurrent(id);
      await pick(id);
      if (activeModelPicker !== session || !dialog.open) return;
      session.reposition?.();
    };
    const content = modelPicker(reply.items, now, (id) => { void onPickModel(id); }, tuning, () => dialog.close());
    activeModelPicker = session;
    delete dialog.dataset.wide;
    trigger.setAttribute("aria-expanded", "true");
    dialog.setAttribute("aria-label", copy.model);
    dialog.replaceChildren(content);
    dialog.addEventListener("close", () => {
      if (activeModelPicker === session) activeModelPicker = null;
      dialog.removeAttribute("aria-label");
      const button = $("chips").querySelector(".chip-model");
      button?.setAttribute("aria-expanded", "false");
      if (desktopDocked) button?.focus({ preventScroll: true });
      else button?.focus();
    }, { once: true });
    if (desktopDocked) {
      const anchored = openAnchored(dialog, trigger, {
        side: "top",
        align: "end",
        menu: true,
        onOutsideTrigger: () => !session.justPicked,
      });
      session.reposition = anchored.reposition;
      content.querySelector("input").focus({ preventScroll: true });
    } else {
      clearAnchored(dialog);
      dialog.showModal();
      content.focus({ preventScroll: true });
    }
    return;
  }
  sheet(copy[kind], reply.items.map(({ id, name, label = copy.modes[id] ?? id }) => ({
    label, mark: kind === "model" ? (logo(name, label) ?? h("span", { class: "logo" })) : icon(modeIcon(id)),
    current: now === id, pick: () => pick(id),
  })), anchor instanceof Element ? { anchor, side: "top", align: "end" } : undefined);
}

/** Shows at once; the computer's next word of the conversation has the last one. */
async function tune(kind, id) {
  const { place } = state;
  if (activeModelPicker) activeModelPicker.justPicked = false;
  stickyModels?.cancel();
  const workspace = here();
  const { agent = place.agent ?? "cursor", modelId } = state.chat;
  const before = state.chat.tuning;
  const { label } = before[kind].items.find((item) => item.id === id);
  state.chat = { ...state.chat, tuning: { ...before, [kind]: { ...before[kind], now: id, label } } };
  draw();
  const taken = await run({ type: "pick", kind, id });
  if (taken.type === "done") {
    picks.set(place, { ...picks.get(place), [kind]: id });
    stickyModels?.save(workspace, agent, modelId, picks.get(place));
  } else if (state.place === place) {
    state.chat = { ...state.chat, tuning: before };
    draw();
  }
}

$("toggle-side").addEventListener("click", () => collapse(!state.sidebarCollapsed));
lightMedia.addEventListener("change", () => state.theme === "auto" && applyTheme());
$("project-crumb").addEventListener("click", () => {
  const workspace = here();
  if (workspace) begin(workspace);
});
$("chats").addEventListener("click", (event) => {
  const workspace = state.overview?.workspaces.find((item) => item.id === here());
  const sessionId = state.place?.session;
  const actionItems = [
    ...(sessionId ? [{ label: findLabel, mark: icon("search"), pick: find.open }] : []),
    ...(sessionId ? [{ label: state.pinned.has(sessionId) ? copy.unpin : copy.pin, mark: icon("pin"), pick: () => actions.onTogglePin(sessionId) }] : []),
    ...(state.place && !state.chat?.readOnly && handoffTargets().length ? [{ label: copy.handoff.title, mark: icon("handoff"), pick: openHandoffSheet }] : []),
  ];
  const siblingItems = (workspace?.chats ?? []).map(({ id, label }) => ({
    label: label || copy.untitled,
    current: id === sessionId,
    pick: () => select({ id }),
  }));
  const groups = [];
  if (actionItems.length) groups.push({ items: actionItems });
  if (siblingItems.length) groups.push({ title: workspace ? placeName(workspace) : copy.chats, items: siblingItems });
  if (!groups.length) return;
  sheets(workspace ? placeName(workspace) : copy.chats, groups, { anchor: event.currentTarget, side: "bottom", align: "start" });
});
$("handoff-btn").addEventListener("click", openHandoffSheet);
$("git-btn").addEventListener("click", openGitSheet);
$("new").addEventListener("click", () => begin(here()));
$("home-new").addEventListener("click", () => begin());
$("home-group").addEventListener("click", (e) => actions.onGrouping(e.currentTarget));
for (const id of ["line", "home-line"]) {
  $(id).addEventListener("click", (e) => openSheet(copy.line.title, stretches, { anchor: e.currentTarget, side: "bottom", align: "end" }));
}
for (const id of ["back", "settings-back"]) $(id).addEventListener("click", () => views.back());
$("latest").addEventListener("click", () => {
  find.close();
  state.follow = true;
  scroller.scrollTop = scroller.scrollHeight;
  draw();
});
$("sheet").addEventListener("click", (event) => event.target === $("sheet") && $("sheet").close());

scroller.addEventListener("scroll", () => {
  const follow = resolveTimelineIsAtEnd(scroller);
  if (follow === state.follow) return;
  state.follow = follow;
  $("latest").hidden = !state.chat || follow;
});
// The keyboard, or an approval, takes room from the transcript.
new ResizeObserver(() => state.follow && !find.hasMatch() && (scroller.scrollTop = scroller.scrollHeight)).observe(scroller);

let toastTimer;
function toast(text) {
  $("toast").textContent = text;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => ($("toast").textContent = ""), 4_500);
}

function gate(wording, iconName = "link") {
  views.reset("gate");
  const others = native && wording !== copy.joining ? computers.list : [];
  const brand = h("div", { class: "gate-brand" }, wordmark("remote"));
  $("gate").replaceChildren(h("div", { class: "gate-card" }, brand, notice(wording, iconName), native && wording !== copy.joining ? pairing() : null,
    browserPairing && wording !== copy.joining ? accessControls(wording) : null,
    directory && wording !== copy.joining ? h("a", { class: "pill other", href: directory }, icon("back"), copy.cloudDirectory) : null,
    others.map(({ id, name }) => h("button", { type: "button", class: "pill other", onclick: () => turn(id, true) }, icon("monitor"), name ?? copy.computer))));
}

function beginSession() {
  views.reset("home");
  link.connect();
}

function presentAccess(status) {
  if (status === "paired") return beginSession();
  if (status === "cancelled") return;
  const wording = status === "expired" ? copy.expired : copy.access[status] ?? copy.gate;
  gate(wording, status === "offline" ? "wifiOff" : "link");
}

function accessControls(wording) {
  const ticket = browserPairing.pending;
  const button = (label, action) => h("button", { type: "button", class: "pill", onclick: action }, label);
  if (!ticket) {
    return button(wording === copy.access.offline ? copy.access.retry : copy.access.request, async (event) => {
      event.currentTarget.disabled = true;
      presentAccess(await browserPairing.request());
    });
  }
  const status = h("small", { role: "status" });
  const cancel = button(copy.access.cancel, () => {
    browserPairing.cancel();
    gate(copy.gate);
  });
  const box = h("div", { class: "device-approval" }, h("strong", {}, ticket.code), status, cancel);
  let nextPoll = 0;
  let offline = false;
  async function tick() {
    if (!box.isConnected || ticket !== browserPairing.pending) return;
    if (Date.now() >= nextPoll && !document.hidden || Date.now() >= ticket.expires_at_ms) {
      const result = await browserPairing.poll();
      if (!box.isConnected) return;
      offline = result === "offline" || result === "limited";
      if (!offline && result !== "waiting") return presentAccess(result);
      nextPoll = Date.now() + (offline ? 5000 : 2500);
    }
    const seconds = Math.max(0, Math.ceil((ticket.expires_at_ms - Date.now()) / 1000));
    status.textContent = offline ? copy.access.reconnecting : copy.access.validFor(`${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`);
    setTimeout(tick, 1000);
  }
  setTimeout(tick, 0);
  return box;
}

function join(ticket) {
  if (!link.pair(ticket)) return toast(copy.notALink);
  clear();
  gate(copy.joining, "link");
}

async function look() {
  const read = await scan().catch(() => toast(copy.noCamera));
  if (read) join(read);
}

/** The app's two ways to pair: the camera, or the link by hand. */
function pairing() {
  const typed = h("input", { type: "text", placeholder: copy.pasteLink, "aria-label": copy.pasteLink, autocomplete: "off", autocapitalize: "off", spellcheck: "false" });
  const submit = (event) => {
    event.preventDefault();
    join(typed.value);
  };
  return h("div", { class: "pairing" }, h("button", { type: "button", class: "pill", onclick: look }, copy.scanButton), h("form", { onsubmit: submit }, typed, h("button", { type: "submit", class: "pill" }, copy.join)));
}

for (const [id, name, label] of [
  ["back", "back", copy.back],
  ["toggle-side", "panelLeftClose", copy.toggleSidebar],
  ["handoff-btn", "handoff", copy.handoff.title],
  ["git-btn", "panelRight", copy.git.title],
  ["new", "compose", copy.newChat],
  ["home-new", "compose", copy.newChat],
  ["home-group", "sortGroup", copy.grouping],
  ["settings-back", "back", copy.back],
]) {
  $(id).append(icon(name));
  $(id).setAttribute("aria-label", label);
  $(id).title = label;
}
$("project-crumb").prepend(icon("folder"));
$("scope").append(icon("down"));
$("scope").addEventListener("click", chooseScope);
$("settings-title").textContent = copy.settings;
$("tabs").append(...[["home", "chat", copy.homeTab], ["settings", "gear", copy.settings]].map(([view, name, label]) => h("button", { type: "button", "data-tab": view, onclick: () => views.go(view) }, icon(name), h("span", {}, label))));
feelTouches(document);
$("chats").setAttribute("aria-label", copy.chats);
$("chats").append(icon("down"));
$("latest").append(icon("down"), copy.latest);

setInterval(() => document.hidden || draw(), 60_000);
document.addEventListener("visibilitychange", () => document.hidden || showOpened());
window.addEventListener("pagehide", () => notifications?.clear());
applyTheme();
gate(copy.joining, "link");
if (desktop) beginSession();
else if (native) {
  if (computers.current) beginSession();
  else gate(copy.scan);
} else {
  const code = location.hash.slice(1);
  if (code) history.replaceState(null, "", location.pathname + location.search);
  presentAccess(await browserPairing.open(code));
}
