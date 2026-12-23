//! Browses project folders and previews selected source files alongside the conversation.
import { useEffect, useState, memo } from "react";
import { Folder, FolderOpen, FileCode2, PanelRight, Search, ChevronRight, RefreshCw } from "lucide-react";
import type { ProjectFileEntry } from "~/lib/protocol";
import { useRemoteStore } from "~/transport/store";
import { LineNumber, selectCode } from "./sourceComments";
import { code } from "../CodeLine";

type Nav = { path: string; select: (path: string) => void; zh: boolean };
function Entries({ directory, query = "", nav }: { directory: string; query?: string; nav: Nav }) {
  const [items, setItems] = useState<ProjectFileEntry[]>();
  const [more, setMore] = useState(false);
  const [expanded, setExpanded] = useState<string[]>([]);
  useEffect(() => {
    let live = true;
    setItems(undefined);
    setMore(false);
    const timer = setTimeout(
      async () => {
        const reply = await useRemoteStore
          .getState()
          .sendCommand({ type: "project_files", query, directory: query ? undefined : directory });
        if (!live) return;
        if (reply.type !== "project_files") {
          setItems([]);
          return;
        }
        setMore(reply.truncated);
        setItems(
          reply.entries
            .slice()
            .sort(
              (a, b) =>
                Number(b.kind === "directory") - Number(a.kind === "directory") ||
                a.path.localeCompare(b.path),
            ),
        );
      },
      query ? 180 : 0,
    );
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [directory, query]);
  if (!items) return <span className="px-2">…</span>;
  return (
    <>
      {items.map((item) => {
        const dir = item.kind === "directory",
          open = expanded.includes(item.path);
        const Icon = dir ? (open ? FolderOpen : Folder) : FileCode2;
        const label = query ? item.path : item.path.split("/").pop();
        return (
          <div key={item.path}>
            <button
              title={item.path}
              aria-expanded={dir ? open : undefined}
              aria-current={nav.path === item.path}
              className="flex w-full cursor-pointer items-center gap-1.5 rounded-md px-1.5 py-1.5 text-left hover:bg-secondary aria-current:bg-foreground/10"
              onClick={() =>
                dir
                  ? setExpanded(open ? expanded.filter((p) => p !== item.path) : [...expanded, item.path])
                  : nav.select(item.path)
              }
            >
              <Icon size={14} className={dir ? "shrink-0 text-muted-foreground" : "shrink-0 text-sky-500"} />
              <span className="truncate">{label}</span>
            </button>
            {dir && open && (
              <div className="ml-2 border-l pl-1">
                <Entries directory={item.path} nav={nav} />
              </div>
            )}
          </div>
        );
      })}
      {!items.length && (
        <p className="p-2 text-muted-foreground">{nav.zh ? "没有可显示的文件" : "No files"}</p>
      )}
      {more && (
        <p className="p-2 text-muted-foreground">
          {nav.zh ? "仅显示部分结果，请搜索文件" : "Partial results. Search to narrow."}
        </p>
      )}
    </>
  );
}

const Preview = memo(function Preview({ path, zh }: { path: string; zh: boolean }) {
  const [content, setContent] = useState<{ text?: string; image?: string; truncated?: boolean }>();
  useEffect(() => {
    let live = true,
      url = "";
    void useRemoteStore
      .getState()
      .previewProjectFile(path)
      .then((result) => {
        if (!live) return;
        if (!result) return setContent({});
        const bytes = Uint8Array.from(atob(result.bodyBase64), (c) => c.charCodeAt(0));
        if (result.contentType.startsWith("image/")) {
          url = URL.createObjectURL(new Blob([bytes], { type: result.contentType }));
          setContent({ image: url });
        } else setContent({ text: new TextDecoder().decode(bytes), truncated: result.truncated });
      })
      .catch(() => {
        if (live) setContent({});
      });
    return () => {
      live = false;
      if (url) URL.revokeObjectURL(url);
    };
  }, [path]);
  if (!content) return <span className="m-auto">…</span>;
  if (content.image)
    return <img alt={path} src={content.image} className="m-auto max-h-full max-w-full object-contain" />;
  if (content.text === undefined)
    return <span className="m-auto">{zh ? "无法预览此文件" : "Preview unavailable"}</span>;
  return (
    <div className="min-w-0 flex-1 overflow-auto py-2 select-text">
      <pre className="w-max min-w-full font-mono text-[12px] leading-5">
        <code onMouseUp={selectCode}>
          {content.text.split("\n").map((line, i) => (
            <div
              key={i}
              className="hover:bg-secondary/60"
              data-review-line={JSON.stringify({ kind: "file", path, line: i + 1 })}
            >
              <LineNumber source={{ kind: "file", path, line: i + 1 }} zh={zh} text={line} />
              {code(line, path)}
            </div>
          ))}
        </code>
      </pre>
      {content.truncated && <p>{zh ? "预览已截断" : "Preview truncated"}</p>}
    </div>
  );
});

export function Files({ nav, root, initial }: { nav: Nav; root: string; initial: string }) {
  const [tree, setTree] = useState(Boolean(initial.trim()));
  const [query, setQuery] = useState(initial);
  const [revision, refresh] = useState(0);
  const { zh, path } = nav;
  useEffect(() => {
    setQuery(initial);
    setTree(Boolean(initial.trim()));
  }, [initial]);
  return (
    <>
      <div className="flex h-10 shrink-0 items-center gap-2 border-b px-2 text-xs">
        <div className="flex min-w-0 flex-1 items-center overflow-hidden" title={path}>
          {(path || root).split("/").map((part, i) => (
            <span key={i} className="flex min-w-0 items-center last:shrink-0 last:max-w-[70%]">
              {i > 0 && <ChevronRight size={12} className="mx-1 shrink-0 opacity-40" />}
              <span className="truncate">{part}</span>
            </span>
          ))}
        </div>
        <button
          className="cursor-pointer rounded p-1 hover:bg-secondary"
          aria-label={zh ? "刷新文件" : "Reload files"}
          onClick={() => refresh((v) => v + 1)}
        >
          <RefreshCw size={14} />
        </button>
        <button
          className="cursor-pointer rounded p-1 hover:bg-secondary aria-pressed:bg-secondary"
          aria-label={zh ? "文件树" : "File tree"}
          aria-pressed={tree}
          onClick={() => setTree(!tree)}
        >
          <PanelRight size={15} />
        </button>
      </div>
      <div className="flex min-h-0 flex-1 text-xs" key={revision}>
        {path ? (
          <Preview key={path} path={path} zh={zh} />
        ) : tree ? (
          <span className="m-auto px-2 text-muted-foreground">{zh ? "选择文件预览" : "Select a file"}</span>
        ) : (
          <button
            className="m-auto flex cursor-pointer items-center gap-2 rounded-md border px-3 py-2 hover:bg-secondary"
            onClick={() => setTree(true)}
          >
            <Folder size={15} />
            {zh ? "选择文件预览" : "Select a file"}
          </button>
        )}
        <div className={tree ? "flex w-[40%] min-w-36 max-w-72 shrink-0 flex-col border-l p-2" : "hidden"}>
          <span className="mb-2 shrink-0 truncate px-1 text-muted-foreground">{root}</span>
          <label className="mb-1.5 flex shrink-0 items-center gap-1 rounded-md border px-1.5 py-1">
            <Search size={13} />
            <input
              className="min-w-0 flex-1 outline-none"
              placeholder={zh ? "搜索文件" : "Search files"}
              value={query}
              onChange={(e) => setQuery(e.target.value)}
            />
          </label>
          <div className="min-h-0 flex-1 overflow-auto">
            <Entries nav={nav} directory="" query={query.trim()} />
          </div>
        </div>
      </div>
    </>
  );
}
