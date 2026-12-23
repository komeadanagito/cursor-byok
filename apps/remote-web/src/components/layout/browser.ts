//! Normalizes browser addresses and hands explicit tool actions to the desktop host.
export function browserAddress(input: string): string | null {
  const value = input.trim();
  const local = /^(localhost|127\.0\.0\.1|\[::1\])(:\d+)?(\/|$)/i.test(value);
  try {
    const url = new URL(
      local ? "http://" + value : /^[a-z][\w+.-]*:/i.test(value) ? value : "https://" + value,
    );
    if (!["http:", "https:"].includes(url.protocol) || url.username || url.password) return null;
    return url.href;
  } catch {
    return null;
  }
}

export function nativeTool(
  id: string,
  action: "open" | "reload" | "back" | "forward" | "pick" | "layout" | "hide" | "close",
  value = "",
  bounds?: { x: number; y: number; width: number; height: number },
) {
  window.frameElement?.dispatchEvent(
    new CustomEvent("workspace-tool", { detail: { id, action, value, bounds } }),
  );
}
