//! Maps T3 Code threadFindHighlights.ts matches to live DOM ranges and limits paint to nearby lines.
import { THREAD_FIND_BLOCK_TAGS } from "./threadSearch.js";

const COLLAPSIBLE_SPACE = /[ \t\n\r\f]/;

// Spaces collapse unless white-space preserves them; a detached element has no style and collapses.
const collapsesSpaces = (element) =>
  element !== null && !/^(pre|pre-wrap|break-spaces)$/.test(getComputedStyle(element).whiteSpace);

// A text node's shown text: line breaks read as spaces, and collapsed space runs as one space.
function shownText(value, collapse, afterSpace) {
  if (!collapse && !value.includes("\r\n")) {
    return { text: value.replace(/\n/g, " "), domOffsets: null };
  }
  let text = "";
  const domOffsets = [];
  let space = afterSpace;
  for (let index = 0; index < value.length; index++) {
    const domOffset = index;
    let char = value[index];
    if (char === "\r" && value[index + 1] === "\n") {
      index++;
      char = "\n";
    }
    if (collapse && COLLAPSIBLE_SPACE.test(char)) {
      if (space) continue;
      space = true;
      char = " ";
    } else {
      space = false;
      if (char === "\n") char = " ";
    }
    text += char;
    domOffsets.push(domOffset);
  }
  domOffsets.push(value.length);
  return { text, domOffsets: text.length === value.length ? null : domOffsets };
}

/**
 * One element's shown text as runs. A phrase can cross inline elements but not blocks.
 * `collapseSpaces` reads whitespace runs as the one space the browser shows.
 */
export function collectFindRuns(scope, collapseSpaces = false) {
  const runs = [];
  let text = "";
  let afterSpace = false;
  let nodes = [];
  const flush = () => {
    if (nodes.length > 0) runs.push({ text, nodes });
    text = "";
    afterSpace = false;
    nodes = [];
  };
  const visit = (node, inPre = false) => {
    if (node.nodeType === 3) {
      const value = node.nodeValue ?? "";
      const start = text.length;
      const canCollapse = collapseSpaces && !inPre;
      const collapse =
        canCollapse &&
        (/[\t\r\f]|[ \n]{2}/.test(value) ||
          (afterSpace && COLLAPSIBLE_SPACE.test(value[0] ?? ""))) &&
        collapsesSpaces(node.parentElement);
      const shown = inPre
        ? { text: value, domOffsets: null }
        : shownText(value, collapse, afterSpace);
      // Checking the accumulated text would make V8 flatten the whole run for each token.
      if (canCollapse && shown.text.length > 0) afterSpace = shown.text.endsWith(" ");
      text += shown.text;
      nodes.push({ node, start, end: text.length, domOffsets: shown.domOffsets });
      return;
    }
    const element = node.nodeType === 1 ? (node) : null;
    if (element?.matches("svg")) return;
    if (element?.matches("button, .code-header, .image-count, .marker, .diff-stat, .step-state, [hidden]")) {
      flush();
      return;
    }
    const tag = element?.tagName.toLowerCase() ?? "";
    const block = THREAD_FIND_BLOCK_TAGS.has(tag);
    if (block) flush();
    // A highlighted code block can have thousands of short token spans. Walk the
    // sibling chain directly instead of asking every node for a live NodeList.
    for (let child = node.firstChild; child; child = child.nextSibling) {
      visit(child, inPre || tag === "pre");
    }
    if (block) flush();
  };
  visit(scope);
  flush();
  return runs;
}

/** The DOM range of `length` characters at `offset` of a run's text. */
export function findRunRange(run, offset, length) {
  const { nodes } = run;
  // The first node from `from` whose end is past `position`, or at it when `inclusive`.
  const nodeAt = (position, from, inclusive) => {
    let low = from;
    let high = nodes.length;
    while (low < high) {
      const mid = (low + high) >>> 1;
      const { end } = nodes[mid];
      if (inclusive ? end >= position : end > position) high = mid;
      else low = mid + 1;
    }
    return low;
  };
  const startIndex = nodeAt(offset, 0, false);
  const start = nodes[startIndex];
  const end = nodes[nodeAt(offset + length, startIndex, true)];
  if (!start || !end) return null;
  const domOffset = (entry, position) =>
    entry.domOffsets?.[position - entry.start] ?? position - entry.start;
  const range = new Range();
  range.setStart(start.node, domOffset(start, offset));
  range.setEnd(end.node, domOffset(end, offset + length));
  return range;
}

const INLINE_DISPLAYS = new Set(["inline", "contents"]);
const textRunsByMatches = new WeakMap();

// Splits a row's matches into runs that each lie in one inline formatting context,
// where a later match is never higher on screen. Cells, flex and grid items, and
// inline blocks each start a run, since their text can sit beside earlier text.
function textRuns(row, matches) {
  const cached = textRunsByMatches.get(matches);
  if (cached) return cached;
  const displays = new Map();
  const displayOf = (element) => {
    let display = displays.get(element);
    if (display === undefined) {
      display = getComputedStyle(element).display;
      displays.set(element, display);
    }
    return display;
  };
  const columns = new Map();
  const inColumns = (element) => {
    let multicol = columns.get(element);
    if (multicol === undefined) {
      const style = getComputedStyle(element);
      multicol =
        style.columnCount !== "auto" ||
        style.columnWidth !== "auto" ||
        (element !== row && element.parentElement !== null && inColumns(element.parentElement));
      columns.set(element, multicol);
    }
    return multicol;
  };
  const runs = [];
  let text = null;
  for (const [index, { range }] of matches.entries()) {
    const last = runs.at(-1);
    if (last && range.startContainer === text) {
      last.end = index + 1;
      continue;
    }
    const parent = range.startContainer.parentElement;
    if (!parent) continue;
    text = range.startContainer;
    let box = parent;
    while (box !== row && box.parentElement && INLINE_DISPLAYS.has(displayOf(box)))
      box = box.parentElement;
    // Text directly inside a flex or grid container is an anonymous item of its own.
    const item = /flex|grid/.test(displayOf(box)) ? text : null;
    const hidden = parent.closest("[hidden]") !== null;
    if (last?.end === index && last.box === box && last.item === item && last.hidden === hidden) {
      last.end = index + 1;
      continue;
    }
    runs.push({ start: index, end: index + 1, box, item, hidden, ordered: !inColumns(box) });
  }
  textRunsByMatches.set(matches, runs);
  return runs;
}

// Blink rebuilds every registered highlight Range on any DOM or style change, so
// only matches within a screen of the viewport are painted; the active one always is.
export function matchesInZone(
  row,
  matches,
  zone,
  shown,
) {
  const rowBox = row.getBoundingClientRect();
  if (matches.length === 0 || rowBox.bottom < zone.top || rowBox.top > zone.bottom) return;
  const intersects = (rect) => rect.bottom >= zone.top && rect.top <= zone.bottom;
  for (const run of textRuns(row, matches)) {
    if (run.hidden) continue;
    const boxes = run.box.getClientRects();
    if (boxes.length === 0 || ![...boxes].some(intersects)) continue;
    if (!run.ordered) {
      for (let index = run.start; index < run.end; index++)
        if (intersects(matches[index].range.getBoundingClientRect()))
          shown.add(matches[index].range);
      continue;
    }
    const firstShown = (index, high) => {
      for (; index < high; index++) {
        const rect = matches[index].range.getBoundingClientRect();
        if (rect.height > 0) return [index, rect];
      }
      return [high, null];
    };
    const firstWhere = (isPast) => {
      let low = run.start;
      let high = run.end;
      while (low < high) {
        const mid = (low + high) >>> 1;
        const [probe, rect] = firstShown(mid, high);
        if (!rect || isPast(rect)) high = mid;
        else low = probe + 1;
      }
      return low;
    };
    const end = firstWhere((rect) => rect.top > zone.bottom);
    for (let index = firstWhere((rect) => rect.bottom >= zone.top); index < end; index++)
      shown.add(matches[index].range);
  }
}
