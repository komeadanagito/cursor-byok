//! Controls the isolated browser and attaches picks to the active draft.
import { commentOn } from "./sourceComments";
import {
  MessageSquarePlus,
  Globe,
  ArrowLeft,
  ArrowRight,
  ArrowRightCircle,
  MousePointer2,
  RotateCw,
} from "lucide-react";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { placeKey, useRemoteStore } from "~/transport/store";
import { browserAddress, nativeTool } from "./browser";

export function BrowserPanel({ zh, request }: { zh: boolean; request?: { url: string; selector?: string } }) {
  const [id] = useState(() => crypto.randomUUID());
  const viewport = useRef<HTMLDivElement>(null);
  const [page, setPage] = useState<{ url: string; selector?: string } | null>(null);
  const [address, setAddress] = useState("");
  const key = useRemoteStore((s) => placeKey(s.place));
  const [target, setTarget] = useState<string | null>(null);
  const reviewing = useRef(false);
  const picking = key === target;
  useEffect(() => {
    if (!request) return;
    setAddress(request.url);
    setPage(request);
    setError("");

    setTarget(null);
  }, [request]);
  const [error, setError] = useState("");
  useEffect(() => {
    const host = window.frameElement;
    const selected = (event: Event) => {
      const { path, url } = (event as CustomEvent<{ path: string; url: string }>).detail;
      if (!picking || !viewport.current?.clientWidth) return;
      if (path && reviewing.current) {
        const target = browserAddress(url);
        if (target) commentOn({ kind: "web", path: target, selector: path }, path);
      } else if (path) {
        window.dispatchEvent(new CustomEvent("workspace-element", { detail: path }));
      }
      setTarget(null);
    };
    host?.addEventListener("workspace-selector-" + id, selected);
    return () => host?.removeEventListener("workspace-selector-" + id, selected);
  }, [key, picking, page]);
  useLayoutEffect(() => {
    const area = viewport.current;
    const host = window.frameElement;
    if (!area || !host || !page) return;
    let opened = false;
    let last = "";
    const sync = () => {
      const rect = area.getBoundingClientRect();
      const outer = host.getBoundingClientRect();
      const obscured =
        document.querySelector('[role="dialog"]:not([hidden]), dialog[open]') ||
        host.ownerDocument.querySelector('[role="dialog"]:not([hidden]), dialog[open]');
      if (!rect.width || !rect.height || !outer.width || !outer.height || obscured) {
        if (last) nativeTool(id, "hide");
        last = "";
        return;
      }
      // The Agent iframe starts below the native title bar. Tauri expects window coordinates.
      const bounds = {
        selector: page.selector,
        x: Math.round(outer.x + rect.x),
        y: Math.round(outer.y + rect.y),
        width: Math.floor(rect.width),
        height: Math.floor(rect.height),
      };
      const key = JSON.stringify(bounds);
      if (key === last) return;
      last = key;
      nativeTool(id, opened ? "layout" : "open", page.url, bounds);
      opened = true;
    };
    const sizes = new ResizeObserver(sync);
    sizes.observe(area);
    sizes.observe(host);
    const dialogs = new MutationObserver((records) => {
      if (
        records.some((r) =>
          [...r.addedNodes, ...r.removedNodes].some(
            (n) =>
              n.nodeType === 1 &&
              ((n as Element).matches('[role="dialog"],dialog') ||
                (n as Element).querySelector('[role="dialog"],dialog')),
          ),
        )
      )
        sync();
    });
    for (const doc of [document, host.ownerDocument])
      dialogs.observe(doc.body, { childList: true, subtree: true });
    window.addEventListener("resize", sync);
    sync();
    return () => {
      window.removeEventListener("resize", sync);
      dialogs.disconnect();
      sizes.disconnect();
    };
  }, [page]);

  useEffect(() => () => nativeTool(id, "close"), []);
  const button =
    "inline-flex h-8 cursor-pointer items-center justify-center gap-1 rounded-lg px-2 hover:bg-secondary disabled:cursor-default disabled:opacity-40";
  return (
    <div className="flex min-h-0 flex-1 flex-col gap-1 text-xs">
      <div className="flex items-center gap-0.5 border-b px-1.5 py-1.5">
        <button
          disabled={!page}
          className={button}
          title={zh ? "后退" : "Back"}
          onClick={() => nativeTool(id, "back")}
        >
          <ArrowLeft size={15} />
        </button>
        <button
          disabled={!page}
          className={button}
          title={zh ? "前进" : "Forward"}
          onClick={() => nativeTool(id, "forward")}
        >
          <ArrowRight size={15} />
        </button>
        <button
          disabled={!page}
          className={button}
          title={zh ? "刷新" : "Reload"}
          onClick={() => nativeTool(id, "reload")}
        >
          <RotateCw size={14} />
        </button>
        <form
          className="flex min-w-0 flex-1 items-center rounded-md bg-secondary px-1 focus-within:ring-1 focus-within:ring-muted-foreground"
          onSubmit={(event) => {
            event.preventDefault();
            const url = browserAddress(address);
            if (!url) return setError(zh ? "请输入 HTTP 或 HTTPS 地址" : "Enter an HTTP or HTTPS address");
            setError("");
            setAddress(url);
            setTarget(null);

            setPage({ url });
          }}
        >
          <input
            autoFocus
            className="min-w-0 flex-1 px-2 py-2 outline-none"
            placeholder="localhost:5173"
            aria-label={zh ? "网址" : "Address"}
            value={address}
            onChange={(e) => setAddress(e.target.value)}
          />
          <button className={button} aria-label={zh ? "打开网页" : "Open page"}>
            <ArrowRightCircle size={16} />
          </button>
        </form>

        <button
          disabled={!page}
          className={button + " ml-1 bg-secondary"}
          onClick={() => {
            reviewing.current = false;
            setTarget(key);
            nativeTool(id, "pick");
          }}
        >
          <MousePointer2 size={14} />
          {zh ? "选取元素" : "Pick element"}
        </button>
        <button
          className={button}
          disabled={!page}
          aria-label={zh ? "评论网页元素" : "Comment on element"}
          title={zh ? "评论网页元素" : "Comment on element"}
          onClick={() => {
            reviewing.current = true;
            setTarget(key);
            nativeTool(id, "pick");
          }}
        >
          <MessageSquarePlus size={15} />
        </button>
      </div>
      {error && (
        <p role="alert" className="px-3 text-error">
          {error}
        </p>
      )}
      <div
        ref={viewport}
        data-browser-viewport
        className="grid min-h-0 flex-1 place-items-center bg-background text-muted-foreground"
      >
        {!page && (
          <span className="flex flex-col items-center gap-3">
            <Globe size={32} strokeWidth={1.2} className="opacity-50" />
            {zh ? "输入网址，按回车在此浏览" : "Enter a URL to browse here"}
          </span>
        )}
      </div>
    </div>
  );
}
