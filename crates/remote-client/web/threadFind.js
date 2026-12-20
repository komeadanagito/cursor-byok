//! Coordinates T3 Code ThreadFindBar and threadFind.ts navigation independently of the composer.
import { copy } from "./copy.js";
import { h, icon } from "./dom.js";
import { collectFindRuns, findRunRange, matchesInZone } from "./threadFindRanges.js";
import { findThreadSearchOccurrences } from "./threadSearch.js";

function clampThreadFindIndex(index, total) {
  if (total <= 0 || !Number.isFinite(index) || index < 0) return 0;
  return Math.min(Math.trunc(index), total - 1);
}
export function stepThreadFindIndex(index, total, delta) {
  if (total <= 0) return 0;
  const clamped = clampThreadFindIndex(index, total);
  return ((clamped + delta) % total + total) % total;
}
export function formatThreadFindCount(index, total) {
  return total <= 0 ? "0/0" : `${clampThreadFindIndex(index, total) + 1}/${total}`;
}

export const findLabel = copy.find.title;
const scopes = ".human, .prose, .todos, .step-line, .step-body pre";
const inactiveName = "t3-thread-find";
const activeName = "t3-thread-find-active";

function collectThreadFindRanges(scope, query) {
  const matches = [];
  for (const run of collectFindRuns(scope, true)) {
    const lengths = [];
    const offsets = findThreadSearchOccurrences(run.text, query, lengths);
    for (const [index, offset] of offsets.entries()) {
      const range = findRunRange(run, offset, lengths[index]);
      if (range) matches.push({ scope, occurrence: matches.length, range });
    }
  }
  return matches;
}

// ThreadFindProvider keeps navigation and streaming updates below the chat render loop.
export function threadFind(scroller, transcript) {
  const input = h("input", { type:"search", placeholder:findLabel, "aria-label":findLabel,
    maxlength:"200", spellcheck:"false", autocomplete:"off", enterkeyhint:"next" });
  const count = h("span", { class:"find-count" });
  const announce = h("span", { class:"find-announcement", "aria-live":"polite" });
  const button = (label, glyph, onclick) => h("button", { type:"button", "aria-label":label, title:label, onclick }, icon(glyph));
  const previous = button(copy.find.previous, "up", () => step(-1));
  const next = button(copy.find.next, "down", () => step(1));
  const bar = h("div", { class:"thread-find", role:"search", "aria-label":findLabel, hidden:true },
    input, count, announce, previous, next, button(copy.close, "cross", () => close(true)));
  scroller.before(bar);

  let query = "";
  let index = 0;
  let matches = [];
  let frame = null;
  let dirty = false;
  let returnFocus;
  const cache = new Map();

  function paint() {
    if (!CSS.highlights || !window.Highlight) return;
    const viewport = scroller.getBoundingClientRect();
    const zone = { top: viewport.top - viewport.height, bottom: viewport.bottom + viewport.height };
    const shown = new Set();
    for (const [scope, ranges] of cache) {
      if (ranges.length) matchesInZone(scope, ranges, zone, shown);
    }
    const selected = matches[index]?.range;
    shown.delete(selected);
    CSS.highlights.set(inactiveName, new Highlight(...shown));
    CSS.highlights.set(activeName, selected ? new Highlight(selected) : new Highlight());
  }

  function select(navigate) {
    const match = matches[index];
    previous.disabled = next.disabled = !match;
    count.textContent = query ? formatThreadFindCount(index, matches.length) : "";
    if (navigate) {
      announce.textContent = count.textContent;
      if (match) reveal(match.range);
    }
    paint();
  }

  function reveal(range) {
    // Code and tables may scroll independently from the outer transcript.
    for (let parent = range.startContainer.parentElement; parent && parent !== scroller; parent = parent.parentElement) {
      if (!parent.matches("pre, .table, .folded")) continue;
      const rect = range.getBoundingClientRect();
      const box = parent.getBoundingClientRect();
      if (rect.left < box.left || rect.right > box.right) parent.scrollLeft += rect.left - box.left - 24;
      if (rect.top < box.top || rect.bottom > box.bottom) parent.scrollTop += rect.top - box.top - 24;
    }
    const rect = range.getBoundingClientRect();
    const box = scroller.getBoundingClientRect();
    if (rect.top < box.top + 12 || rect.bottom > box.bottom - 12) {
      scroller.scrollTop += rect.top - box.top - (box.height - rect.height) / 2;
    }
  }

  function refresh(navigate) {
    dirty = false;
    const current = matches[index];
    const live = new Set();
    matches = [];
    if (query) {
      for (const scope of transcript.querySelectorAll(scopes)) {
        if (scope.closest("details:not([open]) > :not(summary)")) continue;
        live.add(scope);
        if (!cache.has(scope)) cache.set(scope, collectThreadFindRanges(scope, query));
        for (const match of cache.get(scope)) matches.push(match);
      }
    }
    for (const scope of cache.keys()) if (!live.has(scope)) cache.delete(scope);
    if (navigate) {
      // readThreadFindPosition starts at the first match below the viewport's top.
      const top = scroller.getBoundingClientRect().top;
      let before = null;
      index = Math.max(0, matches.findIndex(({ scope, range }) => {
        if (scope === before) return false;
        if (scope.getBoundingClientRect().bottom > top) return range.getBoundingClientRect().bottom > top;
        before = scope;
        return false;
      }));
    } else {
      const retained = matches.findIndex(match => match.scope === current?.scope && match.occurrence === current.occurrence);
      index = retained >= 0 ? retained : clampThreadFindIndex(index, matches.length);
    }
    select(navigate);
  }

  function step(delta) {
    if (dirty) refresh(false);
    index = stepThreadFindIndex(index, matches.length, delta);
    select(true);
  }

  function schedule() {
    if (frame !== null || !query || bar.hidden) return;
    frame = requestAnimationFrame(() => {
      frame = null;
      if (dirty) refresh(false);
      else paint();
    });
  }

  const observer = new MutationObserver(records => {
    if (!query) return;
    for (const { target } of records) {
      const element = target.nodeType === 1 ? target : target.parentElement;
      const scope = element?.closest(scopes);
      if (scope) cache.delete(scope);
      else if (element?.closest(".turn-time, .message-copy")) continue;
      dirty = true;
    }
    if (dirty) schedule();
  });
  const resize = new ResizeObserver(schedule);

  function open() {
    if (bar.hidden) {
      returnFocus = document.activeElement;
      bar.hidden = false;
      observer.observe(transcript, { subtree:true, childList:true, characterData:true, attributes:true, attributeFilter:["open", "data-wrap"] });
      resize.observe(scroller);
      scroller.addEventListener("scroll", schedule, true);
      refresh(true);
    }
    input.focus({ preventScroll:true });
    input.select();
  }

  function close(restoreFocus = false) {
    if (!restoreFocus && input.value) input.value = query = "";
    if (bar.hidden) return;
    bar.hidden = true;
    observer.disconnect();
    resize.disconnect();
    scroller.removeEventListener("scroll", schedule, true);
    cancelAnimationFrame(frame);
    frame = null;
    matches = [];
    cache.clear();
    CSS.highlights?.delete(inactiveName);
    CSS.highlights?.delete(activeName);
    if (restoreFocus && returnFocus?.isConnected) returnFocus.focus({ preventScroll:true });
    returnFocus = null;
  }

  input.addEventListener("input", () => {
    query = input.value.trim();
    cache.clear();
    refresh(true);
  });
  input.addEventListener("keydown", event => {
    if (event.isComposing || event.keyCode === 229 || event.key !== "Enter") return;
    event.preventDefault();
    event.stopPropagation();
    step(event.shiftKey ? -1 : 1);
  });
  return { open, close, hasMatch:() => matches.length > 0, escape(event) {
    if (bar.hidden || event.key !== "Escape" || event.defaultPrevented || event.isComposing || event.keyCode === 229) return false;
    event.preventDefault();
    close(true);
    return true;
  } };
}
