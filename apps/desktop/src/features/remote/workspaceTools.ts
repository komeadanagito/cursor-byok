//! Routes native workspace requests from the trusted desktop Agent frame.
import { Channel, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export function connectWorkspaceTools(host: HTMLIFrameElement, message: (value: string) => void) {
  // A delayed creation must finish before a subsequent hide or close.
  let pending = Promise.resolve();
  const browsers = new Set<string>();
  const shells = new Map<string, Channel<ArrayBuffer>>();
  const publish = (event: string, detail: unknown) => {
    if (host.isConnected) host.dispatchEvent(new CustomEvent(event, { detail }));
  };
  const browser = (id: string, action: string, address = "", bounds?: unknown) => {
    if (action === "open") browsers.add(id);
    if (action === "close") browsers.delete(id);
    pending = pending
      .then(() => invoke<void>("workspace_browser", { id, action, address, bounds }))
      .catch((error) => {
        if (host.isConnected) message(String(error));
      });
  };
  const terminal = (id: string, request: { action: string }) => {
    const channel = request.action === "open" ? new Channel<ArrayBuffer>() : null;
    const send = (data: unknown) => {
      if (shells.get(id) === channel) publish("workspace-terminal-" + id, data);
    };
    if (channel) {
      shells.set(id, channel);
      channel.onmessage = send;
    }
    if (request.action === "close") shells.delete(id);
    pending = pending
      .then(async () => {
        const label = await invoke<string | null>("workspace_terminal", { id, request, output: channel });
        if (label) send(label);
      })
      .catch((error) => {
        if (host.isConnected) message(String(error));
        if (channel) send(new ArrayBuffer(0));
      });
  };
  const receive = (event: Event) => {
    if (event.target !== host || !("detail" in event)) return;
    const { id, action, value, bounds } = (event as CustomEvent).detail;
    if (action === "terminal") terminal(id, value);
    else browser(id, action, value, bounds);
  };
  const unlisten = listen<[string, string, string]>("workspace-dom-path", ({ payload: [id, path, url] }) => {
    if (browsers.has(id)) publish("workspace-selector-" + id, { path, url });
  });
  host.addEventListener("workspace-tool", receive);
  return () => {
    host.removeEventListener("workspace-tool", receive);
    for (const id of shells.keys()) terminal(id, { action: "close" });
    for (const id of browsers) browser(id, "close");
    void unlisten.then((stop) => stop());
  };
}
