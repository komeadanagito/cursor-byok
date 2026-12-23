//! Renders the desktop project PTY and keeps it mounted across workspace tab changes.
import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import "@xterm/xterm/css/xterm.css";
import { useEffect, useRef, useState } from "react";

function send(id: string, value: Record<string, unknown>) {
  window.frameElement?.dispatchEvent(
    new CustomEvent("workspace-tool", { detail: { id, action: "terminal", value } }),
  );
}

export function TerminalPanel({
  workspace,
  zh,
  active,
}: {
  workspace: string;
  zh: boolean;
  active: boolean;
}) {
  const host = useRef<HTMLDivElement>(null);
  const terminal = useRef<Terminal | null>(null);
  const [label, setLabel] = useState(zh ? "终端" : "Terminal");
  const [ended, setEnded] = useState(false);
  const [generation, restart] = useState(0);
  useEffect(() => {
    const id = crypto.randomUUID();
    const node = host.current!;
    const frame = window.frameElement;
    if (!frame) return;
    const term = new Terminal({
      fontFamily: "Menlo, Monaco, monospace",
      fontSize: 12,
      lineHeight: 1.2,
      cursorBlink: true,
      scrollback: 5000,
    });
    terminal.current = term;
    const fit = new FitAddon();
    term.loadAddon(fit);
    term.open(node);
    let started = false;
    const receive = (event: Event) => {
      const data = (event as CustomEvent).detail;
      if (typeof data === "string") setLabel(data);
      else if (data.byteLength) term.write(new Uint8Array(data));
      else {
        term.options.disableStdin = true;
        setEnded(true);
      }
    };
    frame.addEventListener("workspace-terminal-" + id, receive);
    term.onData((data) => {
      if (started) send(id, { action: "input", data });
    });
    term.onResize(({ cols, rows }) => {
      if (started) send(id, { action: "resize", cols, rows });
    });
    const observer = new ResizeObserver(() => {
      if (!node.clientWidth || !node.clientHeight) return;
      const style = getComputedStyle(node);
      term.options.theme = {
        background: style.backgroundColor,
        foreground: style.color,
        cursor: style.color,
        selectionBackground: "#659cff66",
      };
      fit.fit();
      if (!started) {
        started = true;
        send(id, { action: "open", path: workspace, cols: term.cols, rows: term.rows });
        term.focus();
      }
    });
    observer.observe(node);
    return () => {
      observer.disconnect();
      frame.removeEventListener("workspace-terminal-" + id, receive);
      if (started) send(id, { action: "close" });
      terminal.current = null;
      term.dispose();
    };
  }, [workspace, generation]);
  useEffect(() => {
    if (active) terminal.current?.focus();
  }, [active]);
  return (
    <>
      <div className="flex h-10 shrink-0 items-center justify-between border-b px-3 text-[13px]">
        {label}
        {ended && (
          <button
            className="cursor-pointer rounded-md px-2 py-1 hover:bg-secondary"
            onClick={() => {
              setEnded(false);
              restart((n) => n + 1);
            }}
          >
            {zh ? "重新打开" : "Reopen"}
          </button>
        )}
      </div>
      <div className="min-h-0 flex-1 overflow-hidden bg-card p-2 text-foreground" ref={host} />
    </>
  );
}
