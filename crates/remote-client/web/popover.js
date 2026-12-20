//! Positions desktop anchored popovers on `<dialog id="sheet">` without blocking the viewport.

const DEFAULT_MARGIN = 8;
const DEFAULT_OFFSET = 6;

export function isDesktopPopover(wide) {
  return Boolean(wide?.matches && globalThis.matchMedia?.("(pointer: fine)").matches);
}

/**
 * Computes fixed viewport coordinates and transform-origin for an anchored popover.
 * Flips between `top` and `bottom` when the preferred side overflows and clamps within `margin`.
 */
export function computePopoverPosition(
  anchorRect,
  popupSize,
  viewport,
  { side = "bottom", align = "start", offset = DEFAULT_OFFSET, margin = DEFAULT_MARGIN } = {},
) {
  const width = Math.max(0, popupSize.width);
  const height = Math.max(0, popupSize.height);
  const maxLeft = Math.max(margin, viewport.width - width - margin);
  const maxTop = Math.max(margin, viewport.height - height - margin);

  const rawLeft = align === "end" ? anchorRect.right - width : anchorRect.left;
  const left = Math.round(Math.min(maxLeft, Math.max(margin, rawLeft)));

  const spaceAbove = anchorRect.top - offset - margin;
  const spaceBelow = viewport.height - anchorRect.bottom - offset - margin;
  let chosenSide = side;
  if (side === "top" && height > spaceAbove && spaceBelow > spaceAbove) chosenSide = "bottom";
  else if (side === "bottom" && height > spaceBelow && spaceAbove > spaceBelow) chosenSide = "top";

  const rawTop = chosenSide === "top"
    ? anchorRect.top - offset - height
    : anchorRect.bottom + offset;
  const top = Math.round(Math.min(maxTop, Math.max(margin, rawTop)));

  const anchorCenterX = anchorRect.left + (anchorRect.width ?? (anchorRect.right - anchorRect.left)) / 2;
  const originX = Math.round(Math.min(width, Math.max(0, anchorCenterX - left)));
  const originY = chosenSide === "top" ? Math.round(height) : 0;
  return { left, top, side: chosenSide, originX, originY };
}

function readAnchorRect(anchor) {
  if (!anchor) return null;
  if (typeof anchor.getBoundingClientRect === "function") return anchor.getBoundingClientRect();
  if (Number.isFinite(anchor.x) && Number.isFinite(anchor.y)) {
    return { left: anchor.x, right: anchor.x, top: anchor.y, bottom: anchor.y, width: 0, height: 0 };
  }
  return null;
}

let activeCleanup = null;

export function clearAnchored(dialog) {
  activeCleanup?.();
  activeCleanup = null;
  delete dialog.dataset.anchored;
  delete dialog.dataset.menu;
  dialog.style.removeProperty("left");
  dialog.style.removeProperty("top");
  dialog.style.removeProperty("--origin-x");
  dialog.style.removeProperty("--origin-y");
}

/**
 * Opens `dialog` as a non-modal anchored popover on desktop (no dimming backdrop or inert page).
 * Outside pointer-down and Escape dismiss cleanly and restore focus when requested.
 */
export function openAnchored(dialog, anchor, options = {}) {
  const { side = "bottom", align = "start", offset = DEFAULT_OFFSET, menu = true, onOutsideTrigger = null } = options;
  clearAnchored(dialog);
  delete dialog.dataset.wide;
  dialog.dataset.anchored = "true";
  if (menu) dialog.dataset.menu = "true";

  const place = () => {
    const anchorRect = readAnchorRect(anchor);
    if (!anchorRect || !dialog.open) return;
    // Measure unscaled layout box so @starting-style transforms never skew placement.
    const width = dialog.offsetWidth || dialog.getBoundingClientRect().width;
    const height = dialog.offsetHeight || dialog.getBoundingClientRect().height;
    const pos = computePopoverPosition(
      anchorRect,
      { width, height },
      { width: innerWidth, height: innerHeight },
      { side, align, offset },
    );
    dialog.style.left = `${pos.left}px`;
    dialog.style.top = `${pos.top}px`;
    dialog.style.setProperty("--origin-x", `${pos.originX}px`);
    dialog.style.setProperty("--origin-y", `${pos.originY}px`);
  };

  dialog.tabIndex = -1;
  if (!dialog.open) dialog.show();
  dialog.focus({ preventScroll: true });
  place();
  const frame = requestAnimationFrame(place);

  const onPointerDown = (event) => {
    if (!dialog.open) return;
    if (dialog.contains(event.target)) return;
    if (anchor instanceof Element && anchor.contains(event.target)) {
      if (onOutsideTrigger?.(event) === false) return;
      // Swallow the following click on the same trigger so clicking an open popover toggles it closed.
      const swallow = (clickEvent) => {
        clickEvent.preventDefault();
        clickEvent.stopImmediatePropagation();
      };
      anchor.addEventListener("click", swallow, { capture: true, once: true });
      setTimeout(() => anchor.removeEventListener("click", swallow, true), 400);
    }
    dialog.close();
  };
  const onKeyDown = (event) => {
    if (!dialog.open || event.defaultPrevented || event.isComposing || event.keyCode === 229) return;
    if (event.key !== "Escape") return;
    event.preventDefault();
    event.stopPropagation();
    dialog.close();
    if (anchor instanceof HTMLElement && anchor.isConnected) anchor.focus({ preventScroll: true });
  };
  const onResize = () => place();

  document.addEventListener("pointerdown", onPointerDown, true);
  window.addEventListener("keydown", onKeyDown, true);
  window.addEventListener("resize", onResize);

  const cleanup = () => {
    cancelAnimationFrame(frame);
    document.removeEventListener("pointerdown", onPointerDown, true);
    window.removeEventListener("keydown", onKeyDown, true);
    window.removeEventListener("resize", onResize);
  };
  activeCleanup = cleanup;
  dialog.addEventListener("close", () => {
    if (activeCleanup === cleanup) clearAnchored(dialog);
  }, { once: true });

  return { reposition: place };
}
