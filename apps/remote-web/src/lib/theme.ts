//! Manages Auto / Light / Dark appearance with QueryOne View Transition circular ripple.
import { setSystemBarsTheme } from "~/transport/runtime";

export type ThemePreference = "auto" | "light" | "dark";
export type ResolvedTheme = "light" | "dark";

const THEME_STORAGE_KEY = "cursor-byok-remote-theme";

export function readStoredTheme(): ThemePreference {
  try {
    const raw = localStorage.getItem(THEME_STORAGE_KEY);
    if (raw === "light" || raw === "dark" || raw === "auto") return raw;
  } catch {
    // Ignore private browsing storage errors.
  }
  return "auto";
}

export function resolveTheme(pref: ThemePreference): ResolvedTheme {
  if (pref === "light" || pref === "dark") return pref;
  if (typeof window !== "undefined") {
    if (window.location.pathname === "/__byok-api__/api/remote/agent/index.html") {
      try {
        const desktopTheme = localStorage.getItem("cursor-byok.theme");
        if (desktopTheme === "light" || desktopTheme === "dark") return desktopTheme;
      } catch {
        // Ignore storage errors.
      }
    }
    if (window.matchMedia("(prefers-color-scheme: dark)").matches) {
      return "dark";
    }
  }
  return "light";
}

export function applyThemeToDom(pref: ThemePreference): ResolvedTheme {
  const resolved = resolveTheme(pref);
  const root = document.documentElement;
  root.classList.toggle("dark", resolved === "dark");
  root.dataset.theme = pref;
  const meta = document.getElementById("theme-color");
  meta?.setAttribute("content", resolved === "dark" ? "#0a0a0a" : "#fbfbfc");
  setSystemBarsTheme(resolved === "dark");
  try {
    window.frameElement?.setAttribute("data-agent-theme", resolved);
  } catch {
    // Ignore cross-origin frame access errors.
  }
  try {
    localStorage.setItem(THEME_STORAGE_KEY, pref);
  } catch {
    // Ignore storage failures.
  }
  return resolved;
}

export function switchThemeWithRipple(
  pref: ThemePreference,
  origin?: { x: number; y: number } | null,
): ResolvedTheme {
  const reducedMotion = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  if (reducedMotion || !origin) {
    return applyThemeToDom(pref);
  }
  type TransitionDoc = Document & {
    startViewTransition?: (cb: () => void) => {
      ready: Promise<void>;
      finished: Promise<void>;
    };
  };
  let targetDoc: TransitionDoc = document as TransitionDoc;
  let x = origin.x;
  let y = origin.y;
  let maxW = window.innerWidth;
  let maxH = window.innerHeight;
  let frame: HTMLElement | null = null;
  try {
    const parentDoc = window.parent?.document as TransitionDoc | undefined;
    if (
      window.parent &&
      window.parent !== window &&
      parentDoc?.startViewTransition &&
      window.frameElement
    ) {
      frame = window.frameElement as HTMLElement;
      const rect = frame.getBoundingClientRect();
      x += rect.left;
      y += rect.top;
      maxW = window.parent.innerWidth;
      maxH = window.parent.innerHeight;
      targetDoc = parentDoc;
    }
  } catch {
    // Cross-origin frame: fall back to the iframe document transition.
  }
  if (!targetDoc.startViewTransition) {
    return applyThemeToDom(pref);
  }
  let resolved: ResolvedTheme = resolveTheme(pref);
  const maxRadius = Math.hypot(Math.max(x, maxW - x), Math.max(y, maxH - y));
  const transition = targetDoc.startViewTransition(() => {
    if (frame) frame.dataset.agentThemeSwitching = "true";
    resolved = applyThemeToDom(pref);
    if (frame) void targetDoc.documentElement.offsetHeight;
  });
  void transition.ready.then(() => {
    targetDoc.documentElement.animate(
      {
        clipPath: [
          `circle(0px at ${x}px ${y}px)`,
          `circle(${maxRadius}px at ${x}px ${y}px)`,
        ],
      },
      {
        duration: 420,
        easing: "cubic-bezier(0.22, 1, 0.36, 1)",
        pseudoElement: "::view-transition-new(root)",
      },
    );
  });
  void transition.finished.finally(() => {
    if (frame) delete frame.dataset.agentThemeSwitching;
  });
  return resolved;
}
