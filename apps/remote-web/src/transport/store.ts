//! Zustand workspace store driving the T3 Code Agent Web UI over the cursor-byok remote WebSocket.
import { linkCommentFork, promoteDraftComments } from "./comments";
import { reviewReference } from "~/lib/conversation";
import {contextDivider,conversationText} from "~/lib/conversation";
import { create } from "zustand";

import { detectLocale, getCopy, saveLocale, type Locale } from "~/lib/i18n";
import {
  projectAgents,
  spliceRows,
  workspaceOfSession,
  type ActivePlace,
  type ChatPayload,
  type CheckpointItem,
  type CommandReply,
  type GitStatusInfo,
  type MenuItemOption,
  type OverviewPayload,
  type ProjectFileEntry,
  type TranscriptRow,
} from "~/lib/protocol";
import {
  applyThemeToDom,
  readStoredTheme,
  switchThemeWithRipple,
  type ResolvedTheme,
  type ThemePreference,
} from "~/lib/theme";
import {
  browserId,
  sideWorkspace,
  cancelApproval as cancelPendingApproval,
  pairBrowser,
  pollApproval,
  RemoteLink,
  type ApprovalTicket,
  type ConnectionTarget,
} from "~/transport/link";
import { imageId, prepareImages } from "~/transport/images";
import { setThreadOnScreen } from "~/transport/runtime";

export type GroupBy = "project" | "status" | "date";
export type GateState =
  | "connecting"
  | "ready"
  | "waiting"
  | "denied"
  | "limited"
  | "expired"
  | "relay_unsupported"
  | "unpaired";

export interface ToastNotice {
  id: number;
  text: string;
  tone?: "default" | "error" | "success";
}

const PINNED_KEY = "cursor-byok-remote-pinned";
const GROUP_KEY = "cursor-byok-remote-group";
const COLLAPSED_FOLDERS_KEY = "cursor-byok-remote-collapsed-folders";
const STICKY_MODEL_KEY = "cursor-byok-remote-sticky-models";
const IMAGE_CHUNK_BYTES = 96 * 1024;
const MAX_CACHED_THREADS = 24;

interface CachedThread {
  chat: ChatPayload | null;
  rows: TranscriptRow[];
  checkpoints: CheckpointItem[];
  checkpointRev: number;
}

const threadCache = new Map<string, CachedThread>();

function cacheThread(sessionId: string, entry: CachedThread) {
  threadCache.delete(sessionId);
  threadCache.set(sessionId, entry);
  if (threadCache.size > MAX_CACHED_THREADS) {
    const oldest = threadCache.keys().next().value;
    if (oldest !== undefined) threadCache.delete(oldest);
  }
}

function getCachedThread(sessionId: string): CachedThread | undefined {
  const hit = threadCache.get(sessionId);
  if (!hit) return undefined;
  // Refresh LRU recency
  threadCache.delete(sessionId);
  threadCache.set(sessionId, hit);
  return hit;
}

function readStickyModels(): Record<string, { id: string; label?: string; name?: string }> {
  try {
    const raw = localStorage.getItem(STICKY_MODEL_KEY);
    return raw ? (JSON.parse(raw) as Record<string, { id: string; label?: string; name?: string }>) : {};
  } catch {
    return {};
  }
}

function saveStickyModel(workspace: string, agent: string, model: { id: string; label?: string; name?: string }) {
  const all = readStickyModels();
  all[`${workspace}::${agent}`] = model;
  writeJson(STICKY_MODEL_KEY, all);
}

function bytesToBase64(bytes: Uint8Array): string {
  let binary = "";
  for (let i = 0; i < bytes.length; i += 8192) {
    binary += String.fromCharCode(...bytes.subarray(i, i + 8192));
  }
  return btoa(binary);
}

function readJsonArray(key: string): string[] {
  try {
    const raw = localStorage.getItem(key);
    const parsed = raw ? JSON.parse(raw) : [];
    return Array.isArray(parsed) ? parsed.filter((v): v is string => typeof v === "string") : [];
  } catch {
    return [];
  }
}

function writeJson(key: string, value: unknown) {
  try {
    localStorage.setItem(key, JSON.stringify(value));
  } catch {
    // Ignore storage failures.
  }
}

function readGroupBy(): GroupBy {
  try {
    const raw = localStorage.getItem(GROUP_KEY);
    if (raw === "status" || raw === "date" || raw === "project") return raw;
  } catch {
    // Ignore storage failures.
  }
  return "project";
}

let activeLink: RemoteLink | null = null;
let activeTarget: ConnectionTarget = { mode: "window" };
let pendingInitialSessionId: string | null = null;
let approvalTimer: number | null = null;
let approvalSeq = 0;
let toastSeq = 0;
let chatFlushRaf: number | null = null;
let pendingChatPayloads: ChatPayload[] = [];

function clearApprovalPoll() {
  approvalSeq += 1;
  if (approvalTimer !== null) {
    window.clearTimeout(approvalTimer);
    approvalTimer = null;
  }
}

export function activeConnectionTarget(): ConnectionTarget {
  return activeTarget;
}

export function activeDeviceToken(): string | null {
  return activeLink?.token || null;
}

function reportActiveThread(place: ActivePlace | null) {
  if (activeTarget.mode !== "mobile") return;
  if (place?.kind === "session") {
    const encoded = encodeURIComponent(place.session);
    setThreadOnScreen(`/m/${activeTarget.machineId}/s/${encoded}`);
  } else {
    setThreadOnScreen(null);
  }
}

interface RemoteStoreState {
  // Connection & auth
  gate: GateState;
  approvalTicket: ApprovalTicket | null;
  online: boolean;
  slow: boolean;
  computerName: string;
  overview: OverviewPayload | null;

  // Active thread / draft
  place: ActivePlace | null;
  chat: ChatPayload | null;
  rows: TranscriptRow[];
  loadingThread: boolean;
  draftTextByKey: Record<string, string>;
  menuCache: Record<string, MenuItemOption[]>;
  checkpoints: CheckpointItem[];
  checkpointRev: number;
  gitStatus: GitStatusInfo | null;
  gitDiffPath: string | null;
  gitDiffText: string;
  gitDiffTruncated: boolean;
  loadingGit: boolean;
  loadingDiff: boolean;

  // Layout & preferences
  sidebarOpen: boolean;
  mobileSidebarOpen: boolean;
  diffPanelOpen: boolean;
  diffTab: "changes" | "checkpoints";
  commandPaletteOpen: boolean;
  addProjectOpen: boolean;
  settingsOpen: boolean;
  handoffOpen: boolean;
  previewFilePath: string | null;
  checkpointDiffTarget: { cp: CheckpointItem; diff: string; truncated: boolean } | null;
  checkpointRevertTarget: CheckpointItem | null;
  threadFindOpen: boolean;
  threadFindQuery: string;
  threadFindIndex: number;

  theme: ThemePreference;
  resolvedTheme: ResolvedTheme;
  locale: Locale;
  groupBy: GroupBy;
  pinnedIds: string[];
  collapsedFolders: string[];
  toasts: ToastNotice[];

  // Lifecycle & actions
  boot: (target?: ConnectionTarget, preferredSessionId?: string) => Promise<void>;
  disconnect: () => void;
  cancelApproval: () => Promise<void>;
  reconnect: () => void;
  unpair: () => void;
  toast: (text: string, tone?: ToastNotice["tone"]) => void;
  dismissToast: (id: number) => void;

  setTheme: (pref: ThemePreference, origin?: { x: number; y: number } | null) => void;
  setLocale: (locale: Locale) => void;
  setGroupBy: (groupBy: GroupBy) => void;
  setSidebarOpen: (open: boolean) => void;
  setMobileSidebarOpen: (open: boolean) => void;
  setDiffPanelOpen: (open: boolean) => void;
  setDiffTab: (tab: "changes" | "checkpoints") => void;
  setCommandPaletteOpen: (open: boolean) => void;
  setAddProjectOpen: (open: boolean) => void;
  setSettingsOpen: (open: boolean) => void;
  setHandoffOpen: (open: boolean) => void;
  setPreviewFilePath: (path: string | null) => void;
  setCheckpointDiffTarget: (target: RemoteStoreState["checkpointDiffTarget"]) => void;
  setCheckpointRevertTarget: (cp: CheckpointItem | null) => void;
  setThreadFindOpen: (open: boolean) => void;
  setThreadFindQuery: (query: string) => void;
  setThreadFindIndex: (index: number) => void;

  togglePin: (sessionId: string) => void;
  toggleFolder: (workspaceId: string) => void;

  selectSession: (sessionId: string, source?: ActivePlace) => void;
  branchConversation:(commentId?: string)=>void;
  startDraft: (workspaceId: string, agent?: string, conversation?:Extract<ActivePlace,{kind:"draft"}>["conversation"]) => void;
  updateDraftOptions: (patch: { agent?: string; worktree?: boolean; branch?: string | null }) => void;
  setDraftText: (key: string, text: string) => void;

  sendCommand: (cmd: Record<string, unknown>) => Promise<CommandReply>;
  sendPrompt: (text: string, images?: File[]) => Promise<boolean>;
  stopGeneration: () => Promise<void>;
  answerAsked: (id: string, verdict: unknown) => Promise<boolean>;
  editQueued: (id: string, text: string) => Promise<boolean>;
  moveQueued: (id: string, beforeId: string | null) => Promise<boolean>;
  removeQueued: (id: string) => Promise<boolean>;
  resumeQueue: () => Promise<boolean>;
  searchProjectFiles: (query: string) => Promise<ProjectFileEntry[]>;
  previewProjectFile: (
    path: string,
  ) => Promise<{ contentType: string; bodyBase64: string; truncated: boolean } | null>;
  loadMenu: (kind: "mode" | "model" | "context" | "effort") => Promise<MenuItemOption[]>;
  pickOption: (kind: "mode" | "model" | "context" | "effort", id: string, label?: string, name?: string) => Promise<void>;
  addProject: (path: string) => Promise<boolean>;
  startScratch: () => Promise<void>;
  refreshGit: () => Promise<void>;
  loadGitDiff: (path: string | null) => Promise<void>;
  commitGit: (message: string, push: boolean) => Promise<boolean>;
  removeWorktree: (force: boolean) => Promise<boolean>;
  refreshCheckpoints: () => Promise<void>;
  openCheckpointDiff: (cp: CheckpointItem) => Promise<void>;
  revertCheckpoint: (cp: CheckpointItem, target: "before" | "after", editPrompt: boolean) => Promise<void>;
  runHandoff: (targetAgent: string, note: string, execute: boolean) => Promise<boolean>;
}

export function placeKey(place: ActivePlace | null): string {
  if (!place) return "none";
  if(place.kind==="draft" && place.conversation)return "conversation:"+place.conversation.source+(place.conversation.commentId ? ":"+place.conversation.commentId : "");
  return place.kind === "session" ? `session:${place.session}` : `draft:${place.workspace}:${place.agent}`;
}

export const useRemoteStore = create<RemoteStoreState>((set, get) => {
  const initialTheme = readStoredTheme();
  const initialLocale = detectLocale();

  function tellActivePlace() {
    const { place } = get();
    if (!place || !activeLink) return;
    if (place.kind === "session") {
      activeLink.tell({ attach: place.session });
    } else {
      activeLink.tell({
        draft:
          place.agent && place.agent !== "cursor"
            ? {
                workspace: place.workspace,
                agent: place.agent,
                worktree: Boolean(place.worktree),
                branch: place.branch ?? null,
              }
            : place.workspace,
      });
    }
  }

  return {
    gate: "connecting",
    approvalTicket: null,
    online: false,
    slow: false,
    computerName: "",
    overview: null,

    place: null,
    chat: null,
    rows: [],
    loadingThread: false,
    draftTextByKey: {},
    menuCache: {},
    checkpoints: [],
    checkpointRev: -1,
    gitStatus: null,
    gitDiffPath: null,
    gitDiffText: "",
    gitDiffTruncated: false,
    loadingGit: false,
    loadingDiff: false,

    sidebarOpen: true,
    mobileSidebarOpen: false,
    diffPanelOpen: false,
    diffTab: "changes",
    commandPaletteOpen: false,
    addProjectOpen: false,
    settingsOpen: false,
    handoffOpen: false,
    previewFilePath: null,
    checkpointDiffTarget: null,
    checkpointRevertTarget: null,
    threadFindOpen: false,
    threadFindQuery: "",
    threadFindIndex: 0,

    theme: initialTheme,
    resolvedTheme: applyThemeToDom(initialTheme),
    locale: initialLocale,
    groupBy: readGroupBy(),
    pinnedIds: readJsonArray(PINNED_KEY),
    collapsedFolders: readJsonArray(COLLAPSED_FOLDERS_KEY),
    toasts: [],

    toast: (text, tone = "default") => {
      const id = ++toastSeq;
      set((s) => ({ toasts: [...s.toasts.slice(-3), { id, text, tone }] }));
      window.setTimeout(() => {
        set((s) => ({ toasts: s.toasts.filter((t) => t.id !== id) }));
      }, 4200);
    },

    dismissToast: (id) => set((s) => ({ toasts: s.toasts.filter((t) => t.id !== id) })),

    setTheme: (pref, origin) => {
      const resolvedTheme = switchThemeWithRipple(pref, origin);
      set({ theme: pref, resolvedTheme });
    },

    setLocale: (locale) => {
      saveLocale(locale);
      document.documentElement.lang = locale === "zh" ? "zh-CN" : "en";
      set({ locale });
    },

    setGroupBy: (groupBy) => {
      try {
        localStorage.setItem(GROUP_KEY, groupBy);
      } catch {
        // Ignore storage errors.
      }
      set({ groupBy });
    },

    setSidebarOpen: (sidebarOpen) => set({ sidebarOpen }),
    setMobileSidebarOpen: (mobileSidebarOpen) => set({ mobileSidebarOpen }),
    setDiffPanelOpen: (diffPanelOpen) => {
      set({ diffPanelOpen });
      if (diffPanelOpen) {
        void get().refreshGit();
      }
    },
    setDiffTab: (diffTab) => set({ diffTab }),
    setCommandPaletteOpen: (commandPaletteOpen) => set({ commandPaletteOpen }),
    setAddProjectOpen: (addProjectOpen) => set({ addProjectOpen }),
    setSettingsOpen: (settingsOpen) => set({ settingsOpen }),
    setHandoffOpen: (handoffOpen) => set({ handoffOpen }),
    setPreviewFilePath: (previewFilePath) => set({ previewFilePath }),
    setCheckpointDiffTarget: (checkpointDiffTarget) => set({ checkpointDiffTarget }),
    setCheckpointRevertTarget: (checkpointRevertTarget) => set({ checkpointRevertTarget }),
    setThreadFindOpen: (threadFindOpen) =>
      set((s) => ({
        threadFindOpen,
        threadFindQuery: threadFindOpen ? s.threadFindQuery : "",
        threadFindIndex: 0,
      })),
    setThreadFindQuery: (threadFindQuery) => set({ threadFindQuery, threadFindIndex: 0 }),
    setThreadFindIndex: (threadFindIndex) => set({ threadFindIndex }),

    togglePin: (sessionId) => {
      set((s) => {
        const exists = s.pinnedIds.includes(sessionId);
        const pinnedIds = exists
          ? s.pinnedIds.filter((id) => id !== sessionId)
          : [sessionId, ...s.pinnedIds];
        writeJson(PINNED_KEY, pinnedIds);
        return { pinnedIds };
      });
    },

    toggleFolder: (workspaceId) => {
      set((s) => {
        const exists = s.collapsedFolders.includes(workspaceId);
        const collapsedFolders = exists
          ? s.collapsedFolders.filter((id) => id !== workspaceId)
          : [...s.collapsedFolders, workspaceId];
        writeJson(COLLAPSED_FOLDERS_KEY, collapsedFolders);
        return { collapsedFolders };
      });
    },

    boot: async (target = { mode: "window" }, preferredSessionId) => {
      clearApprovalPoll();
      activeLink?.destroy();
      activeLink = null;
      activeTarget = target;
      pendingInitialSessionId = preferredSessionId ?? null;
      setThreadOnScreen(null);
      threadCache.clear();
      set({
        gate: "connecting",
        approvalTicket: null,
        online: false,
        slow: false,
        overview: null,
        place: null,
        chat: null,
        rows: [],
        loadingThread: false,
      });

      const flushPendingChats = () => {
        chatFlushRaf = null;
        if (pendingChatPayloads.length === 0) return;
        const batch = pendingChatPayloads;
        pendingChatPayloads = [];

        let activeChat = get().chat;
        let activeRows = get().rows;
        let activePlace = get().place;
        let activeRev = get().checkpointRev;
        let activeChanged = false;
        let shouldRefreshCheckpoints = false;

        for (const payload of batch) {
          // Always keep background cache warm even if the user switched threads mid-flight.
          if (payload.session) {
            const cached = getCachedThread(payload.session);
            const isCurrent =
              activePlace?.kind === "session" && activePlace.session === payload.session;
            const baseRows = isCurrent ? activeRows : (cached?.rows ?? []);
            const nextCachedRows = spliceRows(baseRows, payload.from, payload.rows);
            const nextRev =
              typeof payload.checkpointRev === "number"
                ? payload.checkpointRev
                : (cached?.checkpointRev ?? -1);
            cacheThread(payload.session, {
              chat: payload,
              rows: nextCachedRows,
              checkpoints: cached?.checkpoints ?? (isCurrent ? get().checkpoints : []),
              checkpointRev: nextRev,
            });
          }

          const matchesSession =
            Boolean(payload.session) &&
            activePlace?.kind === "session" &&
            activePlace.session === payload.session;
          const matchesDraft =
            !payload.session &&
            Boolean(payload.draft) &&
            activePlace?.kind === "draft" &&
            activePlace.workspace === payload.draft;
          const transitionedFromDraft =
            Boolean(payload.session) && activePlace?.kind === "draft" && (!activePlace.conversation || get().rows.some(r=>r.status==="sending") && payload.session!==activePlace.conversation.source);

          if (!matchesSession && !matchesDraft && !transitionedFromDraft) {
            continue;
          }

          activeRows = spliceRows(
            transitionedFromDraft ? [] : activeRows,
            payload.from,
            payload.rows,
          );
          if (transitionedFromDraft && payload.session && activePlace) {
            activePlace = {
              kind: "session",
              session: payload.session,
              workspace: activePlace.workspace,
              agent: payload.agent ?? activePlace.agent,
            };
          }
          const incomingRev =
            typeof payload.checkpointRev === "number" ? payload.checkpointRev : activeRev;
          if (activePlace?.kind === "session" && incomingRev !== activeRev) {
            shouldRefreshCheckpoints = true;
          }
          activeRev = incomingRev;
          activeChat = payload;
          activeChanged = true;
        }

        if (activeChanged) {
          set({
            place: activePlace,
            chat: activeChat,
            rows: activeRows,
            checkpointRev: activeRev,
            loadingThread: false,
          });
          if (shouldRefreshCheckpoints) {
            void get().refreshCheckpoints();
          }
        }
      };

      const enqueueChat = (payload: ChatPayload) => {
        pendingChatPayloads.push(payload);
        if (chatFlushRaf === null) {
          chatFlushRaf = window.requestAnimationFrame(flushPendingChats);
        }
      };

      const connectWithToken = (id: string, token: string) => {
        clearApprovalPoll();
        if (chatFlushRaf !== null) {
          window.cancelAnimationFrame(chatFlushRaf);
          chatFlushRaf = null;
        }
        pendingChatPayloads = [];
        set({ approvalTicket: null });
        const link = new RemoteLink(
          id,
          token,
          {
            onOpen: () => {
              set({ gate: "ready", online: true, slow: false });
              tellActivePlace();
            },
            onClose: () => {
              set({ online: false, slow: false });
            },
            onSlow: (slow) => set({ slow }),
            onUnpaired: () => {
              threadCache.clear();
              setThreadOnScreen(null);
              set({
                gate: "unpaired",
                online: false,
                overview: null,
                place: null,
                chat: null,
                rows: [],
                loadingThread: false,
              });
            },
            onMessage: (raw) => {
              const type = String(raw.type ?? "");
              if (type === "computer") {
                set({ computerName: String(raw.name ?? "") });
                return;
              }
              if (type === "overview") {
                const overview = raw as unknown as OverviewPayload;
                const prevPlace = get().place;
                set({ overview, gate: "ready" });
                const side = sideWorkspace();
                if (side && !prevPlace) {
                  if (overview.workspaces.some(w => w.id === side)) get().startDraft(side);
                  return;
                }
                if (pendingInitialSessionId) {
                  const wanted = pendingInitialSessionId;
                  const exists = overview.workspaces.some((w) =>
                    w.chats.some((c) => c.id === wanted),
                  );
                  if (exists) {
                    pendingInitialSessionId = null;
                    get().selectSession(wanted);
                    return;
                  }
                }
                // Auto-select the first available thread on initial load (matches T3 Code desktop feel)
                if (!prevPlace && overview.workspaces.length > 0) {
                  const firstChat = overview.workspaces.flatMap((w) => w.chats)[0];
                  if (firstChat) {
                    get().selectSession(firstChat.id);
                  }
                }
                return;
              }
              if (type === "chat") {
                enqueueChat(raw as unknown as ChatPayload);
              }
            },
          },
          target,
        );

        activeLink = link;
        link.connect();
      };

      const result = await pairBrowser(target);
      if (result.status === "paired") {
        connectWithToken(result.id, result.token);
        return;
      }
      if (result.status === "waiting") {
        const seq = ++approvalSeq;
        set({ gate: "waiting", approvalTicket: result.ticket });
        const scheduleNext = (id: string, ticket: ApprovalTicket) => {
          approvalTimer = window.setTimeout(async () => {
            if (seq !== approvalSeq) return;
            const polled = await pollApproval(id, ticket, target);
            if (seq !== approvalSeq) return;
            if (polled.status === "paired") {
              connectWithToken(polled.id, polled.token);
              return;
            }
            if (polled.status === "waiting") {
              scheduleNext(polled.id, polled.ticket);
              return;
            }
            set({ gate: polled.status, approvalTicket: null });
          }, 1500);
        };
        scheduleNext(result.id, result.ticket);
        return;
      }
      set({ gate: result.status, approvalTicket: null });
    },

    disconnect: () => {
      clearApprovalPoll();
      activeLink?.destroy();
      activeLink = null;
      pendingInitialSessionId = null;
      setThreadOnScreen(null);
      threadCache.clear();
      set({
        gate: "connecting",
        approvalTicket: null,
        online: false,
        slow: false,
        overview: null,
        place: null,
        chat: null,
        rows: [],
        loadingThread: false,
        diffPanelOpen: false,
        mobileSidebarOpen: false,
      });
    },

    cancelApproval: async () => {
      const ticket = get().approvalTicket;
      clearApprovalPoll();
      await cancelPendingApproval(browserId(window.location, activeTarget), ticket, activeTarget);
      set({ gate: "unpaired", approvalTicket: null });
    },

    reconnect: () => {
      if (activeLink) {
        activeLink.connect();
      } else {
        void get().boot(activeTarget);
      }
    },

    unpair: () => {
      activeLink?.unpairAndClose();
      activeLink = null;
      set({
        gate: "unpaired",
        online: false,
        overview: null,
        place: null,
        chat: null,
        rows: [],
        settingsOpen: false,
      });
    },

    selectSession: (sessionId, source) => {
      const current = get();
      if (current.place?.kind === "session" && current.place.session === sessionId) {
        if (current.mobileSidebarOpen) set({ mobileSidebarOpen: false });
        return;
      }
      // Snapshot outgoing thread into LRU cache before switching.
      if (current.place?.kind === "session" && (current.rows.length > 0 || current.chat)) {
        cacheThread(current.place.session, {
          chat: current.chat,
          rows: current.rows,
          checkpoints: current.checkpoints,
          checkpointRev: current.checkpointRev,
        });
      }
      const ws = workspaceOfSession(current.overview, sessionId);
      const summary = ws?.chats.find((c) => c.id === sessionId);
      const nextPlace: ActivePlace = {
        kind: "session",
        session: sessionId,
        workspace: ws?.id ?? source?.workspace,
        agent: summary?.agent ?? source?.agent ?? null,
      };
      const cached = getCachedThread(sessionId);
      set({
        place: nextPlace,
        chat: cached?.chat ?? null,
        rows: cached?.rows ?? [],
        loadingThread: !cached,
        checkpoints: cached?.checkpoints ?? [],
        checkpointRev: cached?.checkpointRev ?? -1,
        gitStatus: null,
        gitDiffPath: null,
        gitDiffText: "",
        checkpointDiffTarget: null,
        checkpointRevertTarget: null,
        mobileSidebarOpen: false,
      });
      reportActiveThread(nextPlace);
      tellActivePlace();
      if (get().diffPanelOpen) {
        void get().refreshGit();
      }
    },

    branchConversation:(commentId)=>{
      const {place,chat,overview,rows,loadingThread,online,startDraft}=get();
      if(place?.kind!=="session"||!place.workspace||loadingThread||!online)return;
      const agent=chat?.agent??place.agent??"cursor";
      if(!projectAgents(overview,place.workspace).includes(agent))return;
      const text=conversationText(rows);
      if(!text && !commentId)return;
      const title=workspaceOfSession(overview,place.session)?.chats.find(c=>c.id===place.session)?.label||place.session;
      startDraft(place.workspace,agent,{source:place.session,title,text,commentId});
    },

    startDraft: (workspaceId, preferredAgent, conversation) => {
      const current = get();
      if (current.place?.kind === "session" && (current.rows.length > 0 || current.chat)) {
        cacheThread(current.place.session, {
          chat: current.chat,
          rows: current.rows,
          checkpoints: current.checkpoints,
          checkpointRev: current.checkpointRev,
        });
      }
      const agents = projectAgents(current.overview, workspaceId);
      const agent =
        preferredAgent && agents.includes(preferredAgent)
          ? preferredAgent
          : agents[0] ?? "cursor";
      const nextPlace: ActivePlace = {
        kind: "draft",
        workspace: workspaceId,
        agent,
        conversation,
        worktree: false,
        branch: null,
      };
      set({
        place: nextPlace,
        chat: null,
        rows: [],
        loadingThread: false,
        checkpoints: [],
        checkpointRev: -1,
        gitStatus: null,
        gitDiffPath: null,
        gitDiffText: "",
        checkpointDiffTarget: null,
        checkpointRevertTarget: null,
        mobileSidebarOpen: false,
      });
      reportActiveThread(nextPlace);
      tellActivePlace();
    },

    updateDraftOptions: (patch) => {
      const current = get().place;
      if (!current || current.kind !== "draft") return;
      const next: ActivePlace = {
        ...current,
        ...patch,
      };
      set({ place: next });
      tellActivePlace();
    },

    setDraftText: (key, text) => {
      set((s) => ({ draftTextByKey: { ...s.draftTextByKey, [key]: text } }));
    },

    sendCommand: async (cmd) => {
      if (!activeLink) return { type: "refused", code: "offline" };
      const reply = await activeLink.command(cmd);
      if (reply.type === "refused") {
        const copy = getCopy(get().locale);
        const msg = reply.message || copy.refused[reply.code ?? "failed"] || copy.refused.failed;
        get().toast(msg, "error");
      }
      return reply;
    },

    sendPrompt: async (text, images = []) => {
      const key = placeKey(get().place);
      const message = text.trim();
      if (!message && images.length === 0) return false;
      const origin=get().place;
      const context=origin?.kind==="draft"?origin.conversation?.text:undefined;
      const trimmed=context?message+contextDivider+context:message;
      const isRunning = Boolean(get().chat?.running);
      const optimisticKey = `sending:${Date.now()}`;

      // Upload attached images in 96KB base64 chunks matching cursor-byok server protocol.
      const imageIds: string[] = [];
      const started: string[] = [];
      if (images.length > 0) {
        try {
          const target = get().place;
          for (const file of await prepareImages(images)) {
            const id = imageId();
            const bytes = new Uint8Array(await file.arrayBuffer());
            for (let offset = 0; offset < bytes.length; offset += IMAGE_CHUNK_BYTES) {
              if (get().place !== target) return false;
              if (offset === 0) started.push(id);
              const slice = bytes.subarray(offset, offset + IMAGE_CHUNK_BYTES);
              const chunkReply = await get().sendCommand({
                type: "image_chunk",
                id,
                offset,
                mimeType: file.type || "image/png",
                data: bytesToBase64(slice),
                final: offset + IMAGE_CHUNK_BYTES >= bytes.length,
              });
              if (chunkReply.type !== "done") {
                await Promise.allSettled(
                  started.map((cid) => get().sendCommand({ type: "image_cancel", id: cid })),
                );
                return false;
              }
            }
            if (get().place !== target) return false;
            imageIds.push(id);
          }
        } catch (error) {
          const code = error instanceof Error && error.message === "image_too_large" ? error.message : "image_invalid";
          get().toast(getCopy(get().locale).refused[code], "error");
          await Promise.allSettled(
            started.map((cid) => get().sendCommand({ type: "image_cancel", id: cid })),
          );
          return false;
        }
      }

      set(s=>({
        rows:isRunning?s.rows:[...s.rows,{key:optimisticKey,kind:"human",status:"sending",text:trimmed,images:images.length||undefined}],
        draftTextByKey:{...s.draftTextByKey,[key]:""},
      }));

      const cmd: Record<string, unknown> =
        imageIds.length > 0
          ? { type: "send", text: trimmed, images: imageIds }
          : { type: "send", text: trimmed };
      const reply = await get().sendCommand(cmd);
      if (reply.type === "refused") {
        await Promise.allSettled(
          started.map((cid) => get().sendCommand({ type: "image_cancel", id: cid })),
        );
        set((s) => ({
          rows: s.rows.filter((r) => r.key !== optimisticKey),
          draftTextByKey: { ...s.draftTextByKey, [key]: text },
        }));
        return false;
      }
      if (origin?.kind === "draft" && reply.type === "done" && reply.session) {
        promoteDraftComments(key, reply.session);
      }
      const review = origin?.kind === "draft" ? origin.conversation : undefined;
      if (review?.commentId && message.includes(reviewReference(review.commentId)) &&
          reply.type === "done" && reply.session && reply.session !== review.source) {
        linkCommentFork(review.source, review.commentId, reply.session);
      }
      const current = get().place;
      if (reply.type === "done" && reply.session && current && placeKey(current) === key &&
          (current.kind === "draft" || current.session !== reply.session)) {
        const place: ActivePlace = {
          kind: "session", session: reply.session, workspace: current.workspace, agent: current.agent,
        };
        // A new session's first frame may arrive before its FIFO command reply.
        const cached = getCachedThread(reply.session);
        set({
          place, chat: cached?.chat ?? null, rows: cached?.rows ?? get().rows,
          checkpoints: [], checkpointRev: -1, checkpointDiffTarget: null, checkpointRevertTarget: null,
        });
        reportActiveThread(place);
        activeLink?.tell("overview");
        if (cached) void get().refreshCheckpoints();
      }
      return true;
    },

    stopGeneration: async () => {
      await get().sendCommand({ type: "stop" });
    },

    answerAsked: async (id, verdict) => {
      const reply = await get().sendCommand({ type: "answer", id, verdict });
      return reply.type !== "refused";
    },

    editQueued: async (id, text) => {
      const reply = await get().sendCommand({ type: "queue_edit", id, text });
      return reply.type === "done";
    },

    moveQueued: async (id, beforeId) => {
      const reply = await get().sendCommand({ type: "queue_move", id, beforeId });
      return reply.type === "done";
    },

    removeQueued: async (id) => {
      const reply = await get().sendCommand({ type: "queue_remove", id });
      return reply.type === "done";
    },

    resumeQueue: async () => {
      const reply = await get().sendCommand({ type: "queue_resume" });
      return reply.type === "done";
    },

    searchProjectFiles: async (query) => {
      const reply = await get().sendCommand({ type: "project_files", query });
      if (reply.type === "project_files") {
        return reply.entries;
      }
      return [];
    },

    previewProjectFile: async (path) => {
      const reply = await get().sendCommand({ type: "project_preview", path });
      if (reply.type === "project_preview" && reply.path === path) {
        return {
          contentType: reply.contentType,
          bodyBase64: reply.bodyBase64,
          truncated: Boolean(reply.truncated),
        };
      }
      return null;
    },

    loadMenu: async (kind) => {
      const agent = get().chat?.agent ?? get().place?.agent ?? "cursor";
      const cacheKey = `${agent}:${kind}`;
      const reply = await get().sendCommand({ type: "menu", kind });
      if (reply.type === "menu") {
        set((s) => ({ menuCache: { ...s.menuCache, [cacheKey]: reply.items } }));
        return reply.items;
      }
      return get().menuCache[cacheKey] ?? [];
    },

    pickOption: async (kind, id, label, name) => {
      const prevChat = get().chat;
      if (prevChat) {
        if (kind === "mode" || kind === "model") {
          set({
            chat: {
              ...prevChat,
              [kind]: label ?? id,
              ...(kind === "model" ? { modelName: name ?? label ?? id } : null),
            },
          });
        } else if (prevChat.tuning?.[kind]) {
          const group = prevChat.tuning[kind]!;
          set({
            chat: {
              ...prevChat,
              tuning: {
                ...prevChat.tuning,
                [kind]: { ...group, now: id, value: id, label: label ?? id },
              },
            },
          });
        }
      }
      const reply = await get().sendCommand({ type: "pick", kind, id });
      if (reply.type === "refused" && prevChat) {
        set({ chat: prevChat });
      } else if (reply.type === "done" && kind === "model") {
        const currentPlace = get().place;
        const wsId =
          currentPlace?.kind === "draft"
            ? currentPlace.workspace
            : currentPlace?.workspace ??
              workspaceOfSession(get().overview, currentPlace?.session)?.id;
        const agent = get().chat?.agent ?? currentPlace?.agent ?? "cursor";
        if (wsId) {
          saveStickyModel(wsId, agent, { id, label, name });
        }
      }
    },

    addProject: async (path) => {
      if (!path.trim()) return false;
      const reply = await get().sendCommand({ type: "add_project", path });
      if (reply.type === "done") {
        const copy = getCopy(get().locale);
        get().toast(copy.addProjectDialog.added, "success");
        set({ addProjectOpen: false });
        activeLink?.tell("overview");
        if (reply.workspace) {
          get().startDraft(reply.workspace);
        }
        return true;
      }
      return false;
    },

    startScratch: async () => {
      const reply = await get().sendCommand({ type: "start_scratch" });
      if (reply.type === "done") {
        activeLink?.tell("overview");
        if (reply.workspace) {
          get().startDraft(reply.workspace);
        }
      }
    },

    refreshGit: async () => {
      if (!get().place) return;
      const key = placeKey(get().place);
      set({ loadingGit: true });
      const [statusReply] = await Promise.all([
        get().sendCommand({ type: "git_status" }),
        get().refreshCheckpoints(),
      ]);
      set({ loadingGit: false });
      if (placeKey(get().place) !== key) return;
      if (statusReply.type === "git_status") {
        const status = statusReply.status;
        const files = status.files ?? [];
        const prevPath = get().gitDiffPath;
        const nextPath =
          prevPath && files.some((f) => f.path === prevPath)
            ? prevPath
            : files[0]?.path ?? null;
        set({ gitStatus: status, gitDiffPath: nextPath });
        if (status.isRepo && files.length > 0) {
          await get().loadGitDiff(nextPath);
        } else {
          set({ gitDiffText: "", gitDiffTruncated: false });
        }
      }
    },

    loadGitDiff: async (path) => {
      set({ gitDiffPath: path, loadingDiff: true });
      const reply = await get().sendCommand({ type: "git_diff", path });
      set({ loadingDiff: false });
      if (reply.type === "git_diff") {
        set({ gitDiffText: reply.diff ?? "", gitDiffTruncated: Boolean(reply.truncated) });
      }
    },

    commitGit: async (message, push) => {
      const trimmed = message.trim();
      if (!trimmed) return false;
      const reply = await get().sendCommand({ type: "git_commit", message: trimmed, push });
      if (reply.type === "git_commit") {
        const copy = getCopy(get().locale);
        get().toast(
          reply.pushed ? copy.diff.committedPushed(reply.hash) : copy.diff.committed(reply.hash),
          "success",
        );
        await get().refreshGit();
        return true;
      }
      return false;
    },

    removeWorktree: async (force) => {
      const reply = await get().sendCommand({ type: "worktree_remove", force });
      if (reply.type === "worktree_removed") {
        const copy = getCopy(get().locale);
        get().toast(copy.diff.worktreeRemoved, "success");
        set({
          diffPanelOpen: false,
          place: null,
          chat: null,
          rows: [],
          checkpoints: [],
          gitStatus: null,
        });
        activeLink?.tell("overview");
        return true;
      }
      return false;
    },

    refreshCheckpoints: async () => {
      const key = placeKey(get().place);
      const reply = await get().sendCommand({ type: "checkpoint_list" });
      if (reply.type === "checkpoints" && placeKey(get().place) === key) {
        set({ checkpoints: reply.items ?? [] });
      }
    },

    openCheckpointDiff: async (cp) => {
      const key = placeKey(get().place);
      const reply = await get().sendCommand({ type: "checkpoint_diff", id: cp.id });
      if (reply.type === "checkpoint_diff" && placeKey(get().place) === key) {
        set({
          checkpointDiffTarget: {
            cp,
            diff: reply.diff ?? "",
            truncated: Boolean(reply.truncated),
          },
        });
      }
    },

    revertCheckpoint: async (cp, target, editPrompt) => {
      const place = get().place;
      if (place?.kind !== "session") return;
      const key = placeKey(place);
      set({ checkpointRevertTarget: null, checkpointDiffTarget: null });
      const reply = await get().sendCommand({ type: "checkpoint_revert", id: cp.id, target });
      if (reply.type === "checkpoint_reverted") {
        threadCache.delete(place.session);
        if (placeKey(get().place) !== key) return;
        set({
          diffPanelOpen: false, previewFilePath: null, threadFindOpen: false, threadFindQuery: "",
          gitDiffText: "", gitDiffPath: null, gitDiffTruncated: false, gitStatus: null,
        });
        const copy = getCopy(get().locale);
        const agent = place.agent ?? get().chat?.agent ?? "cursor";
        if (!reply.session || (agent === "cursor" && reply.session === place.session)) {
          get().toast(copy.refused.checkpoint_unsupported, "error");
          return;
        }
        if (reply.session !== place.session) {
          get().selectSession(reply.session, place);
          activeLink?.tell("overview");
        }
        get().toast(
          target === "after" ? copy.checkpoints.restoredAfter(cp.seq) : copy.checkpoints.reverted(cp.seq),
          "success",
        );
        if (editPrompt) {
          const prompt = reply.prompt || cp.prompt || "";
          if (prompt) {
            get().setDraftText(placeKey(get().place), prompt);
          }
        }
        void get().refreshGit();
      }
    },

    runHandoff: async (targetAgent, note, execute) => {
      const reply = await get().sendCommand({
        type: "handoff",
        target_agent: targetAgent,
        note: note.trim() || null,
        execute,
      });
      const copy = getCopy(get().locale);
      if (reply.type === "handoff_prepared") {
        const agentName = copy.agents[reply.agent] ?? reply.agent;
        set({ handoffOpen: false });
        get().startDraft(reply.workspace, reply.agent);
        if (reply.prompt) {
          get().setDraftText(placeKey(get().place), reply.prompt);
        }
        get().toast(copy.handoff.prepared(agentName), "success");
        return true;
      }
      if (reply.type === "handoff_done") {
        const agentName = copy.agents[reply.agent] ?? reply.agent;
        set({ handoffOpen: false });
        get().selectSession(reply.session);
        activeLink?.tell("overview");
        get().toast(copy.handoff.started(agentName), "success");
        return true;
      }
      return false;
    },
  };
});
