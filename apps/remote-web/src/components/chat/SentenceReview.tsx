//! Anchors review controls to a selected passage or the sentence under the pointer.
import {
  autoUpdate,
  computePosition,
  offset,
  flip,
  shift,
  size,
} from "@floating-ui/dom";
import { useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";

function caretAt(x: number, y: number) {
  const pos = document.caretPositionFromPoint?.(x, y);
  const caret = pos ? null : document.caretRangeFromPoint?.(x, y);
  const node = pos?.offsetNode ?? caret?.startContainer;
  const index = pos?.offset ?? caret?.startOffset;
  return { node, index };
}

export function passage(
  root: HTMLElement,
  point?: { clientX: number; clientY: number; target: EventTarget },
) {
  const sel = window.getSelection();
  const range = sel?.rangeCount && !sel.isCollapsed ? sel.getRangeAt(0) : null;
  const prefix = new Range();
  prefix.selectNodeContents(root);
  if (range) {
    if (!root.contains(range.commonAncestorContainer)) return;
    prefix.setEnd(range.startContainer, range.startOffset);
    const raw = range.toString(),
      quote = raw.trim();
    if (quote)
      return { quote, offset: prefix.toString().length + raw.indexOf(quote) };
    return;
  }
  if (
    !point ||
    !(point.target instanceof Element) ||
    point.target.closest("a,button,input,summary,textarea,[role=button]")
  )
    return;
  const { clientX: x, clientY: y } = point;
  const { node, index } = caretAt(x, y);
  if (
    !node ||
    index == null ||
    node.nodeType !== Node.TEXT_NODE ||
    !root.contains(node)
  )
    return;
  const block = node.parentElement?.closest(
    "p,li,pre,h1,h2,h3,h4,h5,h6,td,th,div",
  );
  if (!block || !root.contains(block)) return;
  const text = block.textContent ?? "";
  prefix.setEnd(node, index);
  const cursor = prefix.toString().length;
  prefix.setEnd(block, 0);
  const start = prefix.toString().length;
  const hit = new Intl.Segmenter(undefined, { granularity: "sentence" })
    .segment(text)
    .containing(Math.min(cursor - start, text.length - 1));
  const quote = hit?.segment.trim();
  if (hit && quote)
    return { quote, offset: start + hit.index + hit.segment.indexOf(quote) };
}

// WebKit fills block boundaries in a native selection. Paint only the selected text
// while leaving the browser selection intact for copy and keyboard navigation.
function textRanges(range: Range, root: Element) {
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  const ranges: Range[] = [];
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    if (
      !range.intersectsNode(node) ||
      node.parentElement?.closest('[aria-hidden="true"]')
    )
      continue;
    const part = new Range();
    part.selectNodeContents(node);
    if (node === range.startContainer) part.setStart(node, range.startOffset);
    if (node === range.endContainer) part.setEnd(node, range.endOffset);
    if (part.toString().trim()) ranges.push(part);
  }
  return ranges;
}

// Track the gesture at document scope: the mouse may be released in the gutter.
export function trackSelection(
  e: React.MouseEvent<HTMLDivElement>,
  finish: () => void,
) {
  if (
    e.detail > 1 ||
    e.shiftKey ||
    !(e.target instanceof Element) ||
    e.target.closest("a,button,input,summary,textarea,[role=button]")
  )
    return;
  const root =
    e.currentTarget.querySelector<HTMLElement>("[data-group-key]") ??
    e.currentTarget;
  const { clientX: x, clientY: y } = e;
  const anchor = caretAt(x, y);
  if (!anchor.node || anchor.index == null || !root.contains(anchor.node))
    return;
  // Native WebKit drags extend through non-selectable blocks and can resume after blur.
  e.preventDefault();
  const selection = window.getSelection();
  selection?.removeAllRanges();
  const lane = root.closest(".chat-content-lane");
  const controller = new AbortController();
  const options = { signal: controller.signal, capture: true };
  function clear() {
    lane?.classList.remove("review-selecting");
    CSS.highlights?.delete("review-target");
  }
  function move(event: MouseEvent) {
    if (!root.isConnected || !selection || !anchor.node || anchor.index == null)
      return;
    if (
      selection.isCollapsed &&
      Math.hypot(event.clientX - x, event.clientY - y) < 3
    )
      return;
    const box = root.getBoundingClientRect();
    const focus = caretAt(
      Math.max(box.left + 1, Math.min(box.right - 1, event.clientX)),
      event.clientY,
    );
    if (
      event.clientY <= box.top ||
      event.clientY >= box.bottom ||
      !focus.node ||
      !root.contains(focus.node)
    ) {
      focus.node = root;
      focus.index = event.clientY < y ? 0 : root.childNodes.length;
    }
    if (focus.index == null) return;
    selection.setBaseAndExtent(
      anchor.node,
      anchor.index,
      focus.node,
      focus.index,
    );
    if (selection.isCollapsed || !selection.rangeCount) return clear();
    const parts = textRanges(selection.getRangeAt(0), root);
    if (!parts.length) {
      selection.removeAllRanges();
      return clear();
    }
    if (CSS.highlights) {
      lane?.classList.add("review-selecting");
      CSS.highlights.set("review-target", new Highlight(...parts));
    }
  }
  function end(event: Event) {
    controller.abort();
    if (event.type !== "mouseup") {
      // WebKit can restore a cancelled drag on the next mouseup, even after blur.
      const reset = () => {
        const selection = window.getSelection();
        if (
          selection?.rangeCount &&
          !selection.isCollapsed &&
          selection.getRangeAt(0).intersectsNode(root)
        )
          selection.removeAllRanges();
      };
      reset();
      if (event.type !== "pointerdown") {
        const cancelled = new AbortController();
        const capture = { signal: cancelled.signal, capture: true };
        const release = () => cancelled.abort();
        document.addEventListener("pointerdown", release, capture);
        document.addEventListener("keydown", release, capture);
        document.addEventListener("selectionchange", reset, capture);
        document.addEventListener(
          "mouseup",
          () => {
            reset();
            requestAnimationFrame(() => {
              if (!cancelled.signal.aborted) reset();
              release();
            });
          },
          capture,
        );
      }
      clear();
      return;
    }

    clear();
    if (root.isConnected && !root.contains(event.target as Node)) finish();
  }
  document.addEventListener(
    "keydown",
    (e) => {
      if (e.key === "Escape") end(e);
    },
    options,
  );
  document.addEventListener("pointercancel", end, options);
  document.addEventListener("pointerdown", end, options);
  document.addEventListener("mousemove", move, options);
  document.addEventListener("mouseup", end, options);
  window.addEventListener("blur", end, { signal: controller.signal });
}

// A pointer press that dismissed a review must not open another on click.
export const dismissals = new WeakSet<PointerEvent>();

export function ReviewPopup({
  range,
  close,
  children,
  label,
}: {
  range: Range;
  close: () => void;
  children: ReactNode;
  label: string;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const [style, setStyle] = useState<React.CSSProperties>({
    visibility: "hidden",
  });
  const dismiss = useRef(close);
  dismiss.current = close;
  useLayoutEffect(() => {
    const el = ref.current!;
    let alive = true;
    const root =
      range.startContainer.parentElement?.closest("[data-group-key]");
    const parts = root ? textRanges(range, root) : [range];
    const anchor = {
      contextElement: range.startContainer.parentElement!,
      getBoundingClientRect: () => {
        const first = parts[0]?.getClientRects()[0];
        const last = parts.at(-1)?.getClientRects();
        const end = last?.[last.length - 1];
        return first && end
          ? new DOMRect(first.x, first.y, first.width, end.bottom - first.y)
          : range.getBoundingClientRect();
      },
    };
    const stop = autoUpdate(anchor, el, () => {
      let maxHeight = 0;
      void computePosition(anchor, el, {
        strategy: "fixed",
        placement: "top-start",
        middleware: [
          offset(6),
          flip(),
          shift({ padding: 8 }),
          size({
            padding: 8,
            apply: (args) => {
              maxHeight = args.availableHeight;
            },
          }),
        ],
      }).then(({ x, y }) => {
        if (alive) setStyle({ left: x, top: y, maxHeight });
      });
    });
    const outside = (event: PointerEvent) => {
      if (el.contains(event.target as Node)) return;
      dismissals.add(event);
      dismiss.current();
    };
    const escape = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        dismiss.current();
      }
    };
    const selectionChanged = () => {
      // The editor owns focus once opened. Its caret must not cancel a draft.
      if (el.querySelector("textarea") || !root) return;
      const sel = window.getSelection();
      if (
        !sel?.rangeCount ||
        sel.isCollapsed ||
        !root.contains(sel.getRangeAt(0).commonAncestorContainer)
      )
        dismiss.current();
    };
    const blur = () => {
      if (!el.querySelector("textarea")) dismiss.current();
    };
    document.addEventListener("selectionchange", selectionChanged);
    window.addEventListener("blur", blur);
    document.addEventListener("pointerdown", outside, true);
    document.addEventListener("keydown", escape, true);
    if (CSS.highlights && parts.length) {
      CSS.highlights.set("review-target", new Highlight(...parts));
      root?.classList.add("review-selecting");
    }
    return () => {
      alive = false;
      stop();
      document.removeEventListener("selectionchange", selectionChanged);
      window.removeEventListener("blur", blur);
      root?.classList.remove("review-selecting");
      CSS.highlights?.delete("review-target");
      document.removeEventListener("pointerdown", outside, true);
      document.removeEventListener("keydown", escape, true);
    };
  }, [range]);
  useLayoutEffect(() => {
    const field = ref.current?.querySelector("textarea");
    if (
      style.visibility !== "hidden" &&
      field &&
      document.activeElement !== field
    )
      field.focus({ preventScroll: true });
  });
  return createPortal(
    <div
      ref={ref}
      onMouseDown={(e) => {
        if (!e.currentTarget.querySelector("textarea")) e.preventDefault();
      }}
      role="dialog"
      aria-label={label}
      style={style}
      className="fixed z-50 flex max-w-[calc(100vw-16px)] items-center gap-1 overflow-auto rounded-xl border bg-card p-1 text-foreground shadow-lg"
    >
      {children}
    </div>,
    document.body,
  );
}
