//! Pauses offscreen and hidden-tab shimmer/spinner GPU animations, adapted from T3 lib/visibleAnimation.ts.

const animations = new Map();
let observer = null;
let reducedMotion = null;

function updateAnimation(entry) {
  const running = entry.intersecting && document.visibilityState === "visible" && !reducedMotion?.matches;
  entry.element.style.setProperty("--visible-animation-state", running ? "running" : "paused");
  entry.element.style.setProperty("--visible-animation-will-change", running ? "transform" : "auto");
}

function updateAll() {
  for (const entry of animations.values()) {
    if (!entry.element.isConnected) {
      unobserveVisibleAnimation(entry.element);
      continue;
    }
    updateAnimation(entry);
  }
}

export function observeVisibleAnimation(element) {
  if (!element || typeof IntersectionObserver === "undefined") return;
  if (animations.has(element)) return;
  element.style.setProperty("--visible-animation-state", "paused");
  element.style.setProperty("--visible-animation-will-change", "auto");
  if (observer === null) {
    reducedMotion = globalThis.matchMedia?.("(prefers-reduced-motion: reduce)") ?? null;
    reducedMotion?.addEventListener("change", updateAll);
    document.addEventListener("visibilitychange", updateAll);
    observer = new IntersectionObserver((entries, source) => {
      if (source !== observer) return;
      for (const item of entries) {
        const record = animations.get(item.target);
        if (!record) continue;
        record.intersecting = item.isIntersecting;
        updateAnimation(record);
      }
    });
  }
  const record = { element, intersecting: false };
  animations.set(element, record);
  observer.observe(element);
}

export function unobserveVisibleAnimation(element) {
  if (!element || !animations.has(element)) return;
  animations.delete(element);
  observer?.unobserve(element);
  element.style.removeProperty("--visible-animation-state");
  element.style.removeProperty("--visible-animation-will-change");
  if (animations.size === 0) {
    observer?.disconnect();
    observer = null;
    reducedMotion?.removeEventListener("change", updateAll);
    reducedMotion = null;
    document.removeEventListener("visibilitychange", updateAll);
  }
}
