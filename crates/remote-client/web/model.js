//! What the views show, worked out from what the server reports; touches no page.
const everyChat = (workspaces) => (workspaces ?? []).flatMap((workspace) => workspace.chats);

export const waitingCount = (workspaces) => everyChat(workspaces).filter((chat) => chat.state === "waiting").length;

/** Conversations still running or waiting for an answer. */
export const busyCount = (workspaces) => everyChat(workspaces).filter((chat) => chat.state !== "idle").length;

/** The overview, with the open conversation as its own stream tells it: the overview is seconds late. */
export const withOpen = (workspaces, open) =>
  open ? workspaces.map((workspace) => ({ ...workspace, chats: workspace.chats.map((chat) => (chat.id === open.id ? { ...chat, state: open.state } : chat)) })) : workspaces;

/** What finished or began to wait between two overviews; nothing on the first, which only shows what already was. */
export function changesOf(before, after) {
  if (!before) return [];
  const was = new Map(everyChat(before).map((chat) => [chat.id, chat.state]));
  return everyChat(after).flatMap(({ id, label, state }) => {
    const then = was.get(id);
    if (state === "waiting" && then !== "waiting") return [{ id, label, kind: "waiting" }];
    if (state === "idle" && then === "running") return [{ id, label, kind: "done" }];
    return [];
  });
}

const latest = (workspace) => workspace.chats.reduce((time, chat) => Math.max(time, chat.updatedAt), 0);
const byUse = (workspaces) => (workspaces ?? []).toSorted((a, b) => latest(b) - latest(a));

/** Where a conversation can begin: not on an SSH host, which can only be read. */
export const projectsOf = (workspaces) => byUse(workspaces).filter(({ host }) => !host);

/** The SSH hosts there are conversations of. */
export const hostsOf = (workspaces) => [...new Set((workspaces ?? []).map(({ host }) => host).filter(Boolean))];

/** Only `"local"` projects, or those of one host; all of them when that host has none any more. */
export function scoped(workspaces, scope) {
  const all = workspaces ?? [];
  if (scope === "local") return all.filter(({ host }) => !host);
  return hostsOf(all).includes(scope) ? all.filter(({ host }) => host === scope) : all;
}

export const placeName = ({ title, host }) => (host ? `${title} (${host})` : title);

export const groupOpen = (group, chosen) => chosen.get(group.id) ?? true;

export const workspaceOf = (workspaces, session) =>
  (workspaces ?? []).find((workspace) => workspace.chats.some((chat) => chat.id === session)) ?? null;

/** Conversations in the server's order; the open one's state is the one its own stream reports. */
export function buildThreads(workspaces, { current = null, open = null, pinned = new Set(), now = Date.now() } = {}) {
  return (workspaces ?? []).flatMap((workspace) =>
    workspace.chats.map((chat) => ({
      id: chat.id,
      label: chat.label,
      agent: chat.agent ?? "cursor",
      workspace: workspace.id,
      project: placeName(workspace),
      current: chat.id === current,
      state: chat.id === current && open ? chatState(open) : chat.state,
      ageMinutes: Math.max(0, Math.floor((now - chat.updatedAt) / 60_000)),
      pinned: pinned.has(chat.id),
    })),
  );
}

export function dateBucket(ageMinutes, nowMs = Date.now()) {
  const age = Number.isFinite(ageMinutes) ? Math.max(0, ageMinutes) : 0;
  const itemTime = nowMs - age * 60_000;
  const now = new Date(nowMs);
  const startOfToday = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime();
  const startOfYesterday = startOfToday - 86_400_000;
  const startOfWeek = startOfToday - 7 * 86_400_000;
  if (itemTime >= startOfToday) return "today";
  if (itemTime >= startOfYesterday) return "yesterday";
  if (itemTime >= startOfWeek) return "week";
  return "earlier";
}

export function formatAge(ageMinutes, locale) {
  const zh = locale === "zh-CN", pt = locale === "pt-BR";
  const minutes = Number.isFinite(ageMinutes) ? Math.max(0, Math.floor(ageMinutes)) : 0;
  if (minutes < 1) return zh ? "刚刚" : pt ? "agora" : "now";
  if (minutes < 60) return zh ? `${minutes}分钟` : pt ? `${minutes} min` : `${minutes}m`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return zh ? `${hours}小时` : pt ? `${hours} h` : `${hours}h`;
  const days = Math.floor(hours / 24);
  if (days < 7) return zh ? `${days}天` : pt ? `${days} d` : `${days}d`;
  const weeks = Math.floor(days / 7);
  return zh ? `${weeks}周` : pt ? `${weeks} sem` : `${weeks}w`;
}

export function groupThreads(workspaces, threads, mode = "project", now = Date.now()) {
  const groups = [];
  const pinned = threads.filter((item) => item.pinned);
  if (pinned.length) groups.push({ id: "pinned", kind: "pinned", items: pinned });
  const rest = threads.filter((item) => !item.pinned);
  const bucketed = (names, bucketOf) => {
    for (const bucket of names) {
      const items = rest.filter((item) => bucketOf(item) === bucket);
      if (items.length) groups.push({ id: `${mode}:${bucket}`, kind: mode, bucket, items });
    }
  };
  if (mode === "date") {
    rest.sort((a, b) => a.ageMinutes - b.ageMinutes);
    bucketed(["today", "yesterday", "week", "earlier"], (item) => dateBucket(item.ageMinutes, now));
  } else if (mode === "status") bucketed(["waiting", "running", "idle"], (item) => item.state);
  // A project without conversations is still where one can begin.
  else {
    const folders = byUse(workspaces).map(({ id, title, host }) => ({
      id: `project:${id}`, kind: "project", workspace: id, title: placeName({ title, host }), host: host ?? null, items: [],
    }));
    const folderByProject = new Map(folders.map((folder) => [folder.workspace, folder]));
    for (const thread of rest) folderByProject.get(thread.workspace)?.items.push(thread);
    groups.push(...folders);
  }
  return groups;
}

// T3 Code Sidebar.tsx keeps the routed thread visible even in a closed project.
const PROJECT_FOLDER_PREVIEW_COUNT = 6;

export function projectPreview(threads, current, collapsed, showAll) {
  const previewCount = collapsed ? 0 : PROJECT_FOLDER_PREVIEW_COUNT;
  const tail = threads.slice(previewCount);
  const hidden = tail.filter((thread) => thread.id !== current).length;
  const items = (!collapsed && showAll) || !hidden
    ? threads
    : [...threads.slice(0, previewCount), ...tail.filter((thread) => thread.id === current)];
  return { items, hidden };
}

export function resolveAdjacentThreadId(input) {
  const { currentThreadId, direction, threadIds } = input;

  const currentIndex = currentThreadId === null ? -1 : threadIds.indexOf(currentThreadId);
  if (currentIndex === -1) {
    return direction === "previous" ? (threadIds.at(-1) ?? null) : (threadIds[0] ?? null);
  }

  if (threadIds.length === 1) return null;
  const step = direction === "previous" ? -1 : 1;
  return threadIds[(currentIndex + step + threadIds.length) % threadIds.length] ?? null;
}

/** A message carries the rows from where they differ from what was sent before. */
export const spliceRows = (rows, { from, rows: changed }) => [...rows.slice(0, from), ...changed];

const groupKind = (row) => {
  if (row.todos) return "todos";
  return row.kind === "human" || row.kind === "assistant" ? row.kind : "steps";
};

export function groupRows(rows) {
  const groups = [];
  for (const row of rows) {
    const kind = groupKind(row);
    const last = groups.at(-1);
    if (kind === "steps" && last?.kind === "steps") last.rows.push(row);
    else groups.push({ kind, key: row.key, rows: [row] });
  }
  return groups;
}

export const stepKind = (row) => (row.kind === "thinking" ? "thinking" : (row.tool?.kind ?? "tool"));

function tallyOf(rows) {
  const tally = { read: 0, searched: 0, ran: 0, used: 0, seconds: 0 };
  for (const row of rows) {
    const kind = stepKind(row);
    if (kind === "thinking") tally.seconds += row.seconds ?? 0;
    else if (kind === "run") tally.ran += 1;
    else if (kind === "read") tally.read += 1;
    else if (kind === "search") tally.searched += 1;
    else tally.used += 1;
  }
  return tally;
}

export const resolveTheme = (pref, prefersLight) =>
  pref === "light" ? "light" : pref === "dark" ? "dark" : prefersLight ? "light" : "dark";

/** Steps that just went by become one counted line; edits, failures and what still runs stand alone. */
export function foldSteps(rows) {
  const items = [];
  const folds = (row) => stepKind(row) !== "edit" && row.status !== "error" && row.status !== "loading";
  for (const row of rows) {
    const last = items.at(-1);
    if (folds(row) && last?.folds) last.rows.push(row);
    else items.push({ key: row.key, rows: [row], folds: folds(row) });
  }
  return items.map(({ key, rows }) => (rows.length > 1 ? { key, rows, tally: tallyOf(rows) } : { key, rows }));
}

export function chatState(chat) {
  if (chat.asked.length) return "waiting";
  return chat.running ? "running" : "idle";
}

/** Answers as the server takes them, or null while a question has none. */
export function answersOf(questions, given) {
  const answers = questions.map(({ id }) => ({ question: id, options: [...(given[id]?.options ?? [])], text: (given[id]?.text ?? "").trim() }));
  return answers.every((answer) => answer.options.length || answer.text) ? answers : null;
}

export function toggleOption(chosen = [], id, multiple) {
  if (chosen.includes(id)) return chosen.filter((other) => other !== id);
  return multiple ? [...chosen, id] : [id];
}

/** Android browsers also say Linux, and iPhones also say Mac. */
const SYSTEMS = ["iPhone", "iPad", "Android", "Macintosh", "Windows", "Linux"];

export const deviceName = (userAgent) => SYSTEMS.find((name) => userAgent.includes(name))?.replace("Macintosh", "Mac") ?? "Browser";

const humans = (rows) => rows.filter((row) => row.kind === "human").length;

/** A message on its way: how many there were before tells when Cursor has it. */
export const sendingAfter = (rows, text) => ({ text, after: humans(rows) });
export const delivered = (rows, sending) => humans(rows) > sending.after;

/**
 * The way from here to the model, stretch by stretch, and `now`: the first that does not hold.
 * `known` says that the computer was reached before; `reachable`, that it has Cursor, once it said so.
 */
export function lineOf({ online, known, slow, reachable, chat }) {
  const phone = online ? (slow ? "slow" : "ok") : known ? "lost" : "connecting";
  const cursor = !online || reachable === undefined ? "unknown" : reachable ? "ok" : "lost";
  const model = cursor !== "ok" || chat?.retry === undefined ? "unknown" : chat.retry !== null ? "retrying" : chat.running ? "ok" : "idle";
  const now = phone !== "ok" ? phone : cursor === "unknown" ? "connecting" : cursor === "lost" ? "unreachable" : model === "retrying" ? "retrying" : "ok";
  return { phone, cursor, model, now, attempt: model === "retrying" ? chat.retry : null };
}

/** What the conversation is about to show, shown already: the message being sent, and Cursor at work on it. */
export function shownRows(rows, chat, sending, quiet = false, line = null) {
  if (chat?.running || chat?.queuePaused || chat?.queued?.length || chat?.error) sending = null;
  const last = rows.at(-1);
  const writing = last?.status === "loading" || (last?.kind === "assistant" && !quiet);
  // Work that seems to stand still says why.
  const held = chat?.running && line && !["ok", "slow"].includes(line.now) ? { wait: line } : null;
  const thinks = held || (chat?.running ? !chat.asked.length && !writing : Boolean(sending));
  return [
    ...rows,
    ...(sending ? [{ key: "sending", kind: "human", text: sending.text, ...(sending.images ? {images:sending.images} : {}), status: "sending" }] : []),
    ...(thinks ? [{ key: "thinking", kind: "thinking", status: "loading", ...held }] : []),
  ];
}

/**
 * Merges a streamed `chat` frame into local conversation state without wiping live
 * state on transient `open: false` frames or leaving `sending` stuck on errors/fast turns.
 */
export function applyChatFrame({ chat, rows, sending }, message) {
  const wasOpen = Boolean(chat?.open);
  const ran = Boolean(chat?.running);
  if (!message.open && wasOpen) {
    return { chat, rows, sending, ran, transient: true };
  }
  const nextRows = message.open ? spliceRows(rows, message) : rows;
  const nextChat = { ...message, open: Boolean(message.open || wasOpen) };
  let nextSending = sending;
  if (nextSending) {
    const failed = message.error !== null && message.error !== undefined;
    const fastDone = Boolean(message.open && !message.running && nextSending.acked);
    if (delivered(nextRows, nextSending) || failed || (ran && !message.running) || fastDone) {
      nextSending = null;
    }
  }
  return { chat: nextChat, rows: nextRows, sending: nextSending, ran, transient: false };
}

/** Cursor can only create sessions in projects already open in its Agents window. */
export function projectAgents(overview, workspace) {
  const agents = [];
  if (overview?.cursor && overview.workspaces.some((item) => item.id === workspace && item.cursor && !item.host)) agents.push("cursor");
  for (const item of overview?.agents ?? []) {
    if (item.available && ["claude_code", "codex", "antigravity"].includes(item.id) && !agents.includes(item.id)) {
      agents.push(item.id);
    }
  }
  return agents;
}

export function initialDraft(overview) {
  for (const { id } of projectsOf(overview.workspaces)) {
    const [agent] = projectAgents(overview, id);
    if (agent) return { draft: id, agent };
  }
  return null;
}

/** The initiating client may receive the command reply before the shared overview. */
export function workspaceProjects(workspaces, added) {
  const projects = workspaces.filter((project) => project.cursor || project.added || project.chats.length);
  for (const id of added) {
    if (!projects.some((project) => project.id === id)) {
      projects.unshift({ id, title: id.split(/[\\/]/).pop() || id, chats: [] });
    }
  }
  return projects.map((project) => {
    const scratch = /[/\\]cursor-byok[/\\]scratch[/\\]([\da-f]{8})-[\da-f-]{27}$/i.exec(project.id);
    return scratch ? { ...project, title: `Scratch · ${scratch[1]}` } : project;
  });
}

export function workspaceTheme(preference, desktopTheme) {
  if (["dark", "light", "auto"].includes(preference)) return preference;
  return desktopTheme === "default-dark" ? "dark" : "light";
}

export function searchProjects(workspaces, text) {
  const query = text.trim().toLowerCase();
  if (!query) return workspaces;
  const matches = (value) => value?.toLowerCase().includes(query);
  return workspaces.flatMap((project) => {
    if (matches(project.title) || matches(project.id)) return [project];
    const chats = project.chats.filter((chat) => matches(chat.label));
    return chats.length ? [{ ...project, chats }] : [];
  });
}
