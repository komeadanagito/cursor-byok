//! Cursor BYOK remote protocol types, incremental row splicing, step folding, and checkpoint alignment.

export interface AgentStatus {
  id: string;
  available: boolean;
}

export interface ChatSummary {
  id: string;
  label?: string | null;
  state?: "idle" | "running" | "waiting" | string;
  updatedAt?: number;
  agent?: string | null;
  worktree?: boolean;
  branch?: string | null;
}

export interface WorkspaceSummary {
  id: string;
  title?: string | null;
  host?: string | null;
  cursor?: boolean;
  chats: ChatSummary[];
}

export interface OverviewPayload {
  type: "overview";
  reachable: boolean;
  cursor?: boolean;
  agents?: AgentStatus[];
  workspaces: WorkspaceSummary[];
}

export interface ProseRun {
  text: string;
  style?: "code" | "strong" | "em";
}

export interface ProseBlock {
  kind?: "paragraph" | "heading" | "quote" | "item" | "code" | "table" | string;
  type?: string;
  runs?: ProseRun[];
  text?: string;
  lang?: string;
  depth?: number;
  marker?: string;
  rows?: string[][];
}

export interface ToolInfo {
  kind?: "read" | "edit" | "run" | "search" | "tool" | string;
  title?: string;
  detail?: string;
  command?: string;
  output?: string;
  path?: string;
  added?: number;
  removed?: number;
}

export interface TodoItem {
  state: "completed" | "in_progress" | "pending" | "cancelled" | string;
  text: string;
}

export interface TranscriptRow {
  key: string;
  index?: number;
  kind: "human" | "assistant" | "thinking" | "tool" | "todos" | string;
  status?: "done" | "loading" | "error" | "sending" | "completed" | string;
  text?: string;
  images?: number;
  imageIds?: string[];
  seconds?: number;
  wait?: string;
  blocks?: ProseBlock[];
  tool?: ToolInfo;
  todos?: TodoItem[];
}

export interface TuningOption {
  id: string;
  label?: string;
}

export interface TuningGroup {
  now?: string;
  value?: string;
  label?: string;
  items: (TuningOption | string)[];
}

export interface ChatTuning {
  effort?: TuningGroup;
  context?: TuningGroup;
}

export interface QuestionOption {
  id: string;
  label: string;
}

export interface AskedQuestion {
  id: string;
  text: string;
  multiple?: boolean;
  options: QuestionOption[];
}

export interface AskedItem {
  id: string;
  kind: string;
  subject?: string | null;
  why?: string | null;
  list?: AskedQuestion[];
}

export interface QueuedItem {
  id: string;
  text: string;
  images?: number;
}

export interface ProjectFileEntry {
  path: string;
  kind?: "file" | "directory" | string;
}

export interface ChatPayload {
  type: "chat";
  session?: string | null;
  draft?: string | null;
  open?: boolean;
  agent?: string | null;
  mode?: string | null;
  model?: string | null;
  modelName?: string | null;
  tuning?: ChatTuning | null;
  running?: boolean;
  externalRunning?: boolean;
  asked?: AskedItem[];
  queued?: QueuedItem[];
  queuePaused?: boolean;
  error?: string | null;
  readOnly?: boolean;
  checkpointRev?: number;
  checkpointThrough?: number;
  retry?: { attempt?: number; seconds?: number } | null;
  from?: number;
  rows?: TranscriptRow[];
}

export interface MenuItemOption {
  id: string;
  name?: string;
  label?: string;
}

export interface GitFileStatus {
  path: string;
  status: string;
  additions: number;
  deletions: number;
}

export interface GitStatusInfo {
  isRepo: boolean;
  branch?: string | null;
  ahead?: number;
  behind?: number;
  isWorktree?: boolean;
  files: GitFileStatus[];
}

export interface CheckpointItem {
  id: string;
  seq: number;
  prompt?: string | null;
  filesChanged: number;
  additions?: number;
  deletions?: number;
  insertions?: number;
  afterRef?: string | null;
}

export type ActivePlace =
  | { kind: "session"; session: string; workspace?: string; agent?: string | null }
  | {
      kind: "draft";
      conversation?: {commentId?:string;source:string;title:string;text:string};
      workspace: string;
      agent: string;
      worktree?: boolean;
      branch?: string | null;
    };

export interface DirectoryPage {
  type: "directories";
  path: string;
  separator: string;
  roots: string[];
  names: string[];
  next: string | null;
}

export type CommandReply =
  | {type:"comments";revision:number;saved?:boolean;notes?:unknown[]}
  | DirectoryPage
  | { type: "done"; session?: string | null; workspace?: string }
  | { type: "refused"; code?: string; message?: string }
  | { type: "menu"; items: MenuItemOption[] }
  | { type: "image_preview"; bodyBase64: string }
  | { type: "git_status"; status: GitStatusInfo }
  | { type: "git_diff"; path?: string | null; diff: string; truncated?: boolean }
  | { type: "git_commit"; hash: string; pushed?: boolean }
  | { type: "worktree_removed"; workspace?: string }
  | { type: "checkpoints"; items: CheckpointItem[] }
  | { type: "checkpoint_diff"; id: string; diff: string; truncated?: boolean }
  | { type: "checkpoint_reverted"; session: string; id: string; prompt?: string }
  | { type: "handoff_prepared"; workspace: string; agent: string; prompt?: string }
  | { type: "handoff_done"; session: string; agent: string }
  | { type: "project_files"; entries: ProjectFileEntry[]; truncated: boolean }
  | {
      type: "project_preview";
      path: string;
      contentType: string;
      bodyBase64: string;
      truncated?: boolean;
    };

/** Applies a server `chat` delta (`from` + `rows`) without dropping earlier transcript rows. */
export function spliceRows(
  existing: readonly TranscriptRow[],
  from: number | undefined,
  incoming: readonly TranscriptRow[] | undefined,
): TranscriptRow[] {
  if (!incoming) return [...existing];
  const start = typeof from === "number" && from >= 0 ? from : 0;
  if (start === 0) return [...incoming];
  return [...existing.slice(0, start), ...incoming];
}

export interface GroupedTimelineItem {
  key: string;
  kind: "human" | "assistant" | "todos" | "steps";
  rows: TranscriptRow[];
}

/** Groups consecutive thinking/tool rows into a single T3 Code WorkLog section. */
export function groupTimelineRows(rows: readonly TranscriptRow[]): GroupedTimelineItem[] {
  const groups: GroupedTimelineItem[] = [];
  for (const row of rows) {
    if (row.kind === "human" || row.kind === "assistant" || row.kind === "todos") {
      groups.push({ key: row.key, kind: row.kind, rows: [row] });
    } else {
      const prev = groups.at(-1);
      if (prev && prev.kind === "steps") {
        prev.rows.push(row);
      } else {
        groups.push({ key: `steps:${row.key}`, kind: "steps", rows: [row] });
      }
    }
  }
  return groups;
}

/** Aligns chronologically recorded turn checkpoints to matching human message groups. */
export function matchCheckpointsToGroups(
  groups: readonly GroupedTimelineItem[],
  checkpoints: readonly CheckpointItem[],
): Map<string, CheckpointItem> {
  const byKey = new Map<string, CheckpointItem>();
  if (!checkpoints.length) return byKey;
  const humanGroups = groups.filter((g) => g.kind === "human" && g.rows[0]?.status !== "sending");
  let cursor = humanGroups.length;
  // Imported history predates local checkpoints, even when prompts repeat.
  for (const cp of [...checkpoints].reverse()) {
    const prefix = (cp.prompt ?? "").replace(/…$/, "").trim();
    for (let i = cursor - 1; i >= 0; i--) {
      const text = (humanGroups[i].rows[0]?.text ?? "").trim();
      if (prefix ? text.startsWith(prefix) : !text) {
        byKey.set(humanGroups[i].key, cp);
        cursor = i;
        break;
      }
    }
  }
  return byKey;
}

/** Normalizes both `{ id, label }` and plain string tuning entries into `{ id, label }`. */
export function normalizeTuningGroup(group: TuningGroup | undefined | null): {
  now: string;
  label: string;
  items: { id: string; label: string }[];
} | null {
  if (!group || !group.items?.length) return null;
  const items = group.items.map((item) =>
    typeof item === "string"
      ? { id: item, label: item }
      : { id: item.id, label: item.label ?? item.id },
  );
  const now = group.now ?? group.value ?? items[0]?.id ?? "";
  const matched = items.find((i) => i.id === now);
  return {
    now,
    label: group.label ?? matched?.label ?? now,
    items,
  };
}

/** Returns available agents for a given workspace. */
export function projectAgents(
  overview: OverviewPayload | null,
  workspaceId?: string | null,
): string[] {
  const list: string[] = [];
  const ws = workspaceId ? overview?.workspaces.find((w) => w.id === workspaceId) : null;
  if (overview?.cursor && (ws ? ws.cursor !== false : true)) {
    list.push("cursor");
  }
  for (const agent of overview?.agents ?? []) {
    if (agent.available && !list.includes(agent.id)) {
      list.push(agent.id);
    }
  }
  if (!list.length && overview?.cursor) {
    list.push("cursor");
  }
  return list;
}

/** Finds which workspace owns a given session ID. */
export function workspaceOfSession(
  overview: OverviewPayload | null,
  sessionId: string | null | undefined,
): WorkspaceSummary | null {
  if (!overview || !sessionId) return null;
  return overview.workspaces.find((w) => w.chats.some((c) => c.id === sessionId)) ?? null;
}
