//! Projects T3 Code's MessagesTimeline rows onto QueryOne's ordered stream and checkpoint snapshots.
import { extractFenceTitle } from "./markdown-fence.js";
import { foldSteps, groupRows, stepKind } from "./model.js";

// Streaming can briefly unset isAtEnd; re-arm near the content bottom.
const TIMELINE_FOLLOW_REARM_THRESHOLD_PX = 40;

export function resolveTimelineIsAtEnd({
  scrollHeight: contentLength, scrollTop: scroll, clientHeight: scrollLength,
}) {
  return contentLength - scroll - scrollLength <= TIMELINE_FOLLOW_REARM_THRESHOLD_PX;
}

export function shouldFollowWorkGroupAppend(
  previous,
  entries,
  distanceFromEnd,
) {
  return (
    previous.length > 0 &&
    entries.length > previous.length &&
    distanceFromEnd <= 1 &&
    previous.every((entry, index) => entry.key === entries[index]?.key)
  );
}

// T3 CommandOutputPanel keeps an independent, much smaller follow margin for terminal output.
const FOLLOW_SLACK_PX = 8;

export function followsCommandOutput(element) {
  return element.scrollHeight - element.scrollTop - element.clientHeight <= FOLLOW_SLACK_PX;
}

export function computeElapsedMs(start, end) {
  if (!Number.isFinite(start) || !Number.isFinite(end)) return null;
  return Math.max(0, end - start);
}

export function fenceHeader(info = "") {
  const label = info.trim();
  const language = label.match(/^\S+/)?.[0] ?? "text";
  return { language, title: extractFenceTitle(label.slice(language.length)) };
}

// T3 DiffStatLabel.tsx keeps counts compact even beside long filenames.
export function formatCompactDiffCount(value, decimal) {
  if (value < 1000) return decimal.format(value);
  if (value < 999_500) {
    const k = value / 1000;
    return `${decimal.format(k < 10 ? Math.round(value / 100) / 10 : Math.round(k))}k`;
  }
  if (value < 999_500_000) {
    const m = value / 1_000_000;
    return `${decimal.format(m < 10 ? Math.round(value / 100_000) / 10 : Math.round(m))}m`;
  }
  const b = value / 1_000_000_000;
  return `${decimal.format(b < 10 ? Math.round(value / 100_000_000) / 10 : Math.round(b))}b`;
}

export function resolveAssistantMessageCopyState({
  text = null,
  showCopyButton,
  streaming,
}) {
  const hasText = text !== null && text.trim().length > 0;
  const visible = showCopyButton && hasText && !streaming;
  return {
    text: hasText ? text : null,
    visible,
  };
}

// The QueryOne wire has no run IDs. T3 keys imported responses by the preceding user prompt.
function deriveTerminalAssistantMessageIds(timelineEntries) {
  const lastAssistantMessageIdByResponseKey = new Map();
  let nullTurnResponseIndex = 0;
  for (const entry of timelineEntries) {
    if (entry.kind === "human") nullTurnResponseIndex += 1;
    if (entry.kind === "assistant") lastAssistantMessageIdByResponseKey.set(nullTurnResponseIndex, entry.key);
  }
  return new Set(lastAssistantMessageIdByResponseKey.values());
}

// As in T3 work-log/presentation.ts, reasoning is not another tool category.
function toolGroupSummaryKind(entries) {
  const tools = entries.filter(entry => entry.kind !== "thinking");
  if (!tools.length) return "reasoning";
  const actions = new Set(tools.map(stepKind));
  return actions.size === 1 ? actions.values().next().value : "mixed";
}

// checkpoint.rs keeps 240 Unicode scalar values and appends an ellipsis when truncated.
// Matching every short prompt as a prefix could put a rollback on an unrelated turn.
function promptKey(text) {
  const trimmed = text.trim();
  if (trimmed.length <= 240) return trimmed;
  let prefix = "";
  let length = 0;
  for (const character of trimmed) {
    if (length++ === 240) return prefix + "…";
    prefix += character;
  }
  return prefix;
}

function matchCheckpoints(groups, checkpoints) {
  const matches = new Map();
  if (!checkpoints.length) return matches;
  const candidates = groups.filter(group => group.kind === "human" && group.rows[0].status !== "sending")
    .map(group => {
      const [row] = group.rows;
      // Rust omits empty text from an image-only row, but its Git prompt is empty.
      return { key: group.key, prompt: row.text || row.images ? promptKey(row.text ?? "") : null };
    });
  let cursor = 0;
  for (const cp of checkpoints) {
    if (typeof cp.prompt !== "string") continue;
    for (let i = cursor; i < candidates.length; i++) {
      const entry = candidates[i];
      if (entry.prompt !== cp.prompt) continue;
      matches.set(entry.key, cp);
      cursor = i + 1;
      break;
    }
  }
  return matches;
}

export function deriveMessagesTimelineRows(rows, checkpoints, { running }) {
  const groups = groupRows(rows);
  const terminal = deriveTerminalAssistantMessageIds(rows);
  const byPrompt = matchCheckpoints(groups, checkpoints);
  const active = running ? groups.findLastIndex(group => group.kind === "human") : groups.length;
  const result = [];
  let checkpoint;
  for (const [index, group] of groups.entries()) {
    const entry = group.rows[0];
    if (group.kind === "human") checkpoint = byPrompt.get(group.key);
    if (group.kind === "steps") {
      for (const part of foldSteps(group.rows)) {
        const kind = part.tally ? "work-toggle" : part.rows[0].status === "loading" ? "work-live" : "work";
        result.push({
          id: "work:" + part.key, kind, rows: part.rows, tally: part.tally,
          summaryKind: part.tally ? toolGroupSummaryKind(part.rows) : null,
        });
      }
    } else {
      const streaming = group.kind === "assistant" && index >= active;
      const message = group.kind === "assistant" && resolveAssistantMessageCopyState({
        text: entry.text, showCopyButton: terminal.has(entry.key), streaming,
      });
      result.push({
        id: group.key,
        kind: group.kind,
        rows: group.rows,
        copy: message?.visible ? message.text : null,
        ...(group.kind === "assistant" ? { streaming } : null),
      });
    }
    // T3 attachTrailingToolGroupsToAssistant places response metadata after any final work.
    if (checkpoint && (index === groups.length - 1 || groups[index + 1].kind === "human")) {
      result.push({ id: "turn:" + checkpoint.id, kind: "turn", checkpoint, live: index >= active && !checkpoint.afterRef });
    }
  }
  return result;
}

export function computeStableMessagesTimelineRows(rows, previous) {
  const sameOrder =
    rows.length === previous.byId.size &&
    rows.every((row, index) => row.id === previous.result[index]?.id);
  const rebuiltIndex = sameOrder ? null : new Map();
  let anyChanged = !sameOrder;
  const result = rows.map((row, index) => {
    rebuiltIndex?.set(row.id, index);
    const oldIndex = sameOrder ? index : previous.byId.get(row.id);
    const prior = oldIndex === undefined ? undefined : previous.result[oldIndex];
    const stable = prior && (prior === row || isRowUnchanged(prior, row)) ? prior : row;
    anyChanged ||= previous.result[index] !== stable;
    return stable;
  });
  return anyChanged ? { byId: rebuiltIndex ?? previous.byId, result } : previous;
}

// spliceRows retains the settled prefix by reference. Never re-serialize the entire
// history or replace a user's text selection just because the tail is streaming.
function isRowUnchanged(a, b) {
  if (a.kind !== b.kind || a.id !== b.id) return false;
  if (a.kind === "turn") return a.checkpoint === b.checkpoint && a.live === b.live;
  return a.copy === b.copy && a.streaming === b.streaming && a.rows.length === b.rows.length && a.rows.every((row, index) => row === b.rows[index]);
}
