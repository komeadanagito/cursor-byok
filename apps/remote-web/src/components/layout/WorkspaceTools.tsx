//! Provides collapsible workspace actions and project file search on wide screens.
import { SourceEditor, revealCode } from "./sourceComments";
import { browserAddress } from "./browser";
import { CommentIndex, locateComment, type Note } from "../chat/ConversationComments";
import { DiffPanelBody } from "../diff/DiffPanel";
import { Counts } from "../diff/Review";
import { OpenTool, icons, type Tool } from "./OpenTool";
import {
  Maximize,
  Minimize,
  ChevronsLeft,
  ChevronsRight,
  File,
  Diff,
  SquareTerminal,
  Globe,
  MessageCircle,
  MessagesSquare,
  X,
  History,
  Search,
  ArrowRightLeft,
} from "lucide-react";
import { useEffect, useState, useRef } from "react";
import { getCopy } from "~/lib/i18n";
import { projectAgents } from "~/lib/protocol";
import { isDesktopEmbed } from "~/transport/link";
import { workspaceTitle } from "~/lib/utils";
import { BrowserPanel } from "./BrowserPanel";
import { TerminalPanel } from "./TerminalPanel";
import { Files } from "./Files";
import { useRemoteStore } from "~/transport/store";

type Instance = "terminal" | "browser";
type Panel = "files" | "side" | `${Instance}:${number}`;
function isInstance(id: string): id is `${Instance}:${number}` {
  return id.startsWith("browser:") || id.startsWith("terminal:");
}

export function WorkspaceTools() {
  const workspace = useRemoteStore((s) => s.place?.workspace);
  const place = useRemoteStore((s) => s.place);
  if (!place) return null;
  return (
    <>
      <Tools key={workspace} workspace={workspace ?? ""} session={place.kind === "session"} />
      <SourceEditor key={JSON.stringify(place)} zh={useRemoteStore.getState().locale.startsWith("zh")} />
    </>
  );
}

function Tools({ workspace, session }: { workspace: string; session: boolean }) {
  const overview = useRemoteStore((s) => s.overview);
  const copy = getCopy(useRemoteStore((s) => s.locale));
  const files = useRemoteStore((s) => s.gitStatus?.files);
  const checkpoints = useRemoteStore((s) => s.checkpoints);
  const diffOpen = useRemoteStore((s) => s.diffPanelOpen);
  const diffTab = useRemoteStore((s) => s.diffTab);
  const [wideTools, setExpanded] = useState(true);
  const expanded = wideTools && !diffOpen;
  const [panel, setPanel] = useState<Panel | null>(null);
  const [width, setWidth] = useState<number>();
  const drag = useRef<{ x: number; width: number } | null>(null);
  const [large, setLarge] = useState(false);
  const counters = useRef({ browser: 0, terminal: 0 });
  const recent = useRef<Partial<Record<Instance, Panel>>>({});
  const addresses = useRef(new Map<string, { url: string; selector?: string }>());
  const [path, selectFile] = useState("");
  const strip = useRef<HTMLDivElement>(null);
  const [tabs, setTabs] = useState<string[]>([]);
  const [filter, setFilter] = useState("");
  const [sideStarted, setSideStarted] = useState(false);
  const local = !!workspace && !workspace.startsWith("ssh://");
  const desktop = typeof window !== "undefined" && isDesktopEmbed();
  const store = useRemoteStore.getState();
  const { zh } = copy;
  const online = useRemoteStore((s) => s.online);
  const running = useRemoteStore((s) => s.chat?.running);
  const place = useRemoteStore((s) => s.place);
  useEffect(() => {
    if (!online || !local || !expanded || running || diffOpen) return;
    let current = true;
    void useRemoteStore
      .getState()
      .sendCommand({ type: "git_status" })
      .then((reply) => {
        if (current && reply.type === "git_status") useRemoteStore.setState({ gitStatus: reply.status });
      });
    return () => {
      current = false;
    };
  }, [online, local, expanded, running, diffOpen, place]);
  const labels = {
    changes: zh ? "更改" : "Changes",
    terminal: zh ? "终端" : "Terminal",
    files: zh ? "文件" : "Files",
    browser: zh ? "浏览器" : "Browser",

    side: zh ? "侧边对话" : "Side chat",
  };
  const open = (next: Panel, value = "") => {
    if (next === "files") setFilter(value);
    if (isInstance(next)) recent.current[next.split(":")[0] as Instance] = next;
    store.setDiffPanelOpen(false);
    setPanel(next);
    setExpanded(false);
    if (next === "side") setSideStarted(true);
  };
  const instance = (kind: Instance, fresh = false, url?: string, selector?: string) => {
    const previous = recent.current[kind];
    if (!fresh && previous && tabs.includes(previous)) return open(previous);
    const id: Panel = `${kind}:${++counters.current[kind]}`;
    if (url) addresses.current.set(id, { url, selector });
    open(id);
  };
  const diff = (tab: "changes" | "checkpoints") => {
    setPanel(null);
    setExpanded(false);
    store.setDiffTab(tab);
    store.setDiffPanelOpen(!(diffOpen && diffTab === tab));
  };
  const action = (Icon: typeof File, title: string, run: () => void, active = false, stats = false) => (
    <button
      type="button"
      aria-label={title}
      title={title}
      onClick={run}
      data-active={active}
      className="flex h-8 w-full shrink-0 cursor-pointer items-center gap-2 rounded-lg px-2 text-left transition-colors hover:bg-secondary hover:text-foreground data-[active=true]:bg-secondary data-[active=true]:text-foreground"
    >
      <Icon className="size-4 shrink-0" strokeWidth={1.7} />
      {expanded && <span className="truncate">{title}</span>}
      {expanded && stats && !!files?.length && <Counts files={files} />}
    </button>
  );
  const name = workspaceTitle({ id: workspace });
  const visible = diffOpen ? null : panel;
  const active = diffOpen ? "changes" : visible;
  const current = active === "files" && path ? "file:" + path : active;
  useEffect(() => {
    if (current)
      setTabs((before) =>
        before.includes(current)
          ? before
          : [...before.filter((t) => t !== "files" || current.indexOf("file:") !== 0), current],
      );
  }, [current]);
  useEffect(() => {
    const list = strip.current;
    if (!list || !current) return;
    const reveal = () =>
      list.querySelector('[data-current="true"]')?.scrollIntoView({ block: "nearest", inline: "nearest" });
    reveal();
    const observer = new ResizeObserver(reveal);
    observer.observe(list);
    return () => observer.disconnect();
  }, [current, tabs]);
  const tab = (id: string) => {
    const file = id.startsWith("file:") ? id.slice(5) : "";
    const kind = file ? "files" : (id.split(":")[0] as Tool);
    const Icon = icons[kind];
    const number = isInstance(id) ? Number(id.split(":")[1]) : 1;
    const title = file.split("/").pop() || labels[kind] + (number > 1 ? " " + number : "");
    return (
      <div
        key={id}
        className="group/tab flex min-w-0 shrink-0 items-center rounded-md hover:bg-secondary data-[current=true]:bg-foreground/[.07]"
        data-current={current === id}
      >
        <button
          role="tab"
          aria-label={title}
          aria-selected={current === id}
          title={file || title}
          className="flex min-w-0 cursor-pointer items-center gap-1.5 px-2 py-1 text-left"
          onClick={() => {
            if (file) selectFile(file);
            if (isInstance(id)) open(id);
            else choose(kind, kind === "files" ? filter : undefined);
          }}
        >
          <Icon className="shrink-0" size={14} />
          <span className="max-w-32 truncate">{title}</span>
        </button>
        <button
          aria-label={(zh ? "关闭 " : "Close ") + title}
          className="ml-auto cursor-pointer p-1 opacity-0 group-hover/tab:opacity-80 focus:opacity-100"
          onClick={() => {
            setTabs((before) => before.filter((t) => t !== id));
            addresses.current.delete(id);
            if ((kind === "browser" || kind === "terminal") && recent.current[kind] === id) {
              recent.current[kind] = tabs.filter((t) => t !== id && t.startsWith(kind + ":")).at(-1) as
                Panel | undefined;
            }
            if (file === path && file) selectFile("");
            if (current === id) {
              setLarge(false);
              setPanel(null);
              store.setDiffPanelOpen(false);
              setExpanded(true);
            }
          }}
        >
          <X size={12} />
        </button>
      </div>
    );
  };
  const choose = (tool: Tool, value?: string) => {
    if (tool === "terminal" || tool === "browser") return instance(tool, true, value);
    if (tool === "changes") {
      if (!diffOpen) diff("changes");
      else store.setDiffTab("changes");
    } else open(tool, value);
  };
  useEffect(() => {
    let cancel: (() => void) | undefined;
    function jump(e: Event) {
      cancel?.();
      const source = (e as CustomEvent<Note>).detail.source;
      if (!source) return;
      const missing = () => store.toast(zh ? "无法定位原文" : "Source unavailable", "error");
      if (source.kind === "web") {
        const url = browserAddress(source.path);
        if (!desktop || !url) return missing();
        return instance("browser", true, url, source.selector);
      }
      if (source.kind === "file") {
        if (!local || !window.matchMedia("(min-width:768px)").matches) return missing();
        open("files");
        selectFile(source.path);
      } else {
        choose("changes");
        void store.loadGitDiff(source.path);
      }
      cancel = revealCode(source, missing);
    }
    window.addEventListener(locateComment, jump);
    return () => {
      cancel?.();
      window.removeEventListener(locateComment, jump);
    };
  }, [place, zh]);
  return (
    <aside
      className="hidden min-h-0 max-w-[max(320px,calc(100%-300px))] shrink-0 md:flex"
      style={
        active && !large
          ? { position: "relative", width: width ?? "min(calc(43vw + 40px),800px)" }
          : undefined
      }
    >
      {active && !large && (
        <div
          role="separator"
          tabIndex={0}
          aria-orientation="vertical"
          aria-label={zh ? "调整面板宽度" : "Resize panel"}
          className="absolute inset-y-0 -left-1 z-20 w-2 touch-none cursor-col-resize select-none after:absolute after:inset-y-0 after:left-[3px] after:w-[3px] hover:after:bg-blue-500/60 focus-visible:after:bg-blue-500 active:after:bg-blue-500"
          onDoubleClick={() => setWidth(undefined)}
          onKeyDown={(e) => {
            if (!["ArrowLeft", "ArrowRight"].includes(e.key)) return;
            e.preventDefault();
            setWidth(
              Math.max(320, e.currentTarget.parentElement!.offsetWidth + (e.key === "ArrowLeft" ? 24 : -24)),
            );
          }}
          onPointerDown={(e) => {
            if (e.button !== 0) return;
            drag.current = { x: e.clientX, width: e.currentTarget.parentElement!.offsetWidth };
            e.currentTarget.setPointerCapture(e.pointerId);
          }}
          onPointerMove={(e) => {
            if (!drag.current || !e.currentTarget.hasPointerCapture(e.pointerId)) return;
            const limit = e.currentTarget.parentElement!.parentElement!.clientWidth - 300;
            setWidth(Math.max(320, Math.min(limit, drag.current.width + drag.current.x - e.clientX)));
          }}
          onLostPointerCapture={() => {
            drag.current = null;
          }}
        />
      )}
      {local && (
        <section
          className={
            active
              ? "flex min-h-0 flex-col overflow-hidden border-l bg-card " +
                (large ? "absolute inset-0 z-40" : "min-w-0 flex-1")
              : "hidden"
          }
        >
          <div className="flex h-11 shrink-0 items-center gap-1 border-b bg-muted/40 px-2 text-[13px] font-medium">
            <div
              ref={strip}
              role="tablist"
              className="flex min-w-0 gap-1 overflow-x-auto [scrollbar-width:none]"
            >
              {tabs.map((id) => tab(id))}
            </div>
            <OpenTool tabs={tabs} zh={zh} desktop={desktop} labels={labels} choose={choose} />
            <button
              className="ml-auto cursor-pointer rounded-md p-1.5 hover:bg-secondary"
              aria-label={large ? (zh ? "还原" : "Restore") : zh ? "放大" : "Expand panel"}
              onClick={() => setLarge(!large)}
            >
              {large ? <Minimize size={15} /> : <Maximize size={15} />}
            </button>
            <button
              className="cursor-pointer rounded-md p-1.5 hover:bg-secondary"
              aria-label={zh ? "关闭面板" : "Close panel"}
              onClick={() => {
                setPanel(null);
                setLarge(false);
                store.setDiffPanelOpen(false);
                setExpanded(true);
              }}
            >
              <X size={15} />
            </button>
          </div>
          {diffOpen && <DiffPanelBody desktop />}
          {(tabs.some((t) => t === "files" || t.startsWith("file:")) || visible === "files") && (
            <div className={visible === "files" ? "flex min-h-0 flex-1 flex-col" : "hidden"}>
              <Files nav={{ zh, path, select: selectFile }} initial={filter} root={name} />
            </div>
          )}
          {desktop &&
            tabs.filter(isInstance).map((id) => (
              <div key={id} className={visible === id ? "flex min-h-0 flex-1 flex-col" : "hidden"}>
                {id.startsWith("browser:") ? (
                  <BrowserPanel zh={zh} request={addresses.current.get(id)} />
                ) : (
                  <TerminalPanel workspace={workspace} zh={zh} active={visible === id} />
                )}
              </div>
            ))}
          {sideStarted && (
            <iframe
              data-side-workspace={workspace}
              title={labels.side}
              src={window.location.pathname + "?lang=" + (zh ? "zh-CN" : "en-US")}
              className={visible === "side" ? "min-h-0 w-full flex-1 border-0" : "hidden"}
            />
          )}
        </section>
      )}
      <div
        className={`mt-2 flex shrink-0 max-h-full flex-col self-start p-1 text-[13px] text-foreground/80 ${expanded ? "w-48 mr-3" : "w-[40px]"}`}
      >
        {expanded && session && <CommentIndex zh={zh} />}
        {expanded && tabs.length > 0 && (
          <div role="tablist" className="mb-3 flex max-h-52 flex-col overflow-y-auto border-b pb-2">
            <span className="px-2 py-1 text-xs text-muted-foreground">
              {zh ? "已打开的标签页" : "Open tabs"}
            </span>
            {tabs.map((id) => tab(id))}
          </div>
        )}
        <div className="flex items-center text-muted-foreground">
          {expanded && (
            <span className="min-w-0 flex-1 truncate pl-2 text-xs" title={workspace}>
              {zh ? "工作位置：" : "Workspace · "}
              {name}
            </span>
          )}
          <div className="w-8">
            {action(
              expanded ? ChevronsRight : ChevronsLeft,
              expanded ? (zh ? "收起工具栏" : "Collapse tools") : zh ? "展开工具栏" : "Expand tools",
              () => {
                if (!expanded) {
                  setPanel(null);
                  store.setDiffPanelOpen(false);
                }
                setExpanded(!expanded);
              },
            )}
          </div>
        </div>
        {local && action(File, labels.files, () => open("files"), visible === "files")}
        {local &&
          action(
            Diff,
            zh ? "更改" : "Changes",
            () => diff("changes"),
            diffOpen && diffTab === "changes",
            true,
          )}
        {local &&
          desktop &&
          action(
            SquareTerminal,
            zh ? "终端" : "Terminal",
            () => instance("terminal"),
            visible?.startsWith("terminal:"),
          )}
        {local &&
          desktop &&
          action(Globe, labels.browser, () => instance("browser"), visible?.startsWith("browser:"))}

        {local && desktop && action(MessageCircle, labels.side, () => open("side"), visible === "side")}
        <div className="my-1.5 border-t border-border/60" />
        {local &&
          checkpoints.length > 0 &&
          action(History, copy.diff.checkpointsTab, () => diff("checkpoints"))}
        {!expanded &&
          session &&
          action(MessagesSquare, zh ? "评论" : "Comments", () => {
            setPanel(null);
            store.setDiffPanelOpen(false);
            setExpanded(true);
          })}
        {action(Search, copy.find.open, () => store.setThreadFindOpen(true))}
        {local &&
          session &&
          projectAgents(overview, workspace).length > 1 &&
          action(ArrowRightLeft, copy.handoff.title, () => store.setHandoffOpen(true))}
      </div>
    </aside>
  );
}
