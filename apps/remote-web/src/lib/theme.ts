//! Manages Auto / Light / Dark appearance with QueryOne View Transition circular ripple.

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
  const doc = document as Document & {
    startViewTransition?: (cb: () => void) => { ready: Promise<void> };
  };
  const reducedMotion = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  if (!doc.startViewTransition || reducedMotion || !origin) {
    return applyThemeToDom(pref);
  }
  let resolved: ResolvedTheme = resolveTheme(pref);
  const maxRadius = Math.hypot(
    Math.max(origin.x, window.innerWidth - origin.x),
    Math.max(origin.y, window.innerHeight - origin.y),
  );
  const transition = doc.startViewTransition(() => {
    resolved = applyThemeToDom(pref);
  });
  void transition.ready.then(() => {
    document.documentElement.animate(
      {
        clipPath: [
          `circle(0px at ${origin.x}px ${origin.y}px)`,
          `circle(${maxRadius}px at ${origin.x}px ${origin.y}px)`,
        ],
      },
      {
        duration: 420,
        easing: "cubic-bezier(0.22, 1, 0.36, 1)",
        pseudoElement: "::view-transition-new(root)",
      },
    );
  });
  return resolved;
}
