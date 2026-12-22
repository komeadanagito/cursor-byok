//! Regression tests for protocol row splicing, work-log grouping, checkpoints, and agent discovery.
import { describe, expect, it } from "vitest";

import {
  groupTimelineRows,
  matchCheckpointsToGroups,
  normalizeTuningGroup,
  projectAgents,
  spliceRows,
  type CheckpointItem,
  type OverviewPayload,
  type TranscriptRow,
} from "./protocol";

describe("protocol helpers", () => {
  it("splices incremental row updates without dropping earlier history", () => {
    const initial: TranscriptRow[] = [
      { key: "r0", kind: "human", text: "first" },
      { key: "r1", kind: "assistant", blocks: [{ kind: "paragraph", runs: [{ text: "hi" }] }] },
    ];
    const updated = spliceRows(initial, 1, [
      { key: "r1", kind: "assistant", blocks: [{ kind: "paragraph", runs: [{ text: "hello world" }] }] },
      { key: "r2", kind: "tool", status: "done", tool: { kind: "read", title: "Read", detail: "a.ts" } },
    ]);

    expect(updated.map((r) => r.key)).toEqual(["r0", "r1", "r2"]);
    expect(updated[1].blocks?.[0]?.runs?.[0]?.text).toBe("hello world");
  });

  it("groups consecutive thinking and tool rows into a single work-log section", () => {
    const rows: TranscriptRow[] = [
      { key: "u1", kind: "human", text: "fix bug" },
      { key: "t1", kind: "thinking", status: "done", seconds: 3 },
      { key: "s1", kind: "tool", status: "done", tool: { kind: "read", title: "Read" } },
      { key: "s2", kind: "tool", status: "done", tool: { kind: "edit", title: "Edit" } },
      { key: "a1", kind: "assistant", blocks: [] },
    ];
    const groups = groupTimelineRows(rows);

    expect(groups.map((g) => g.kind)).toEqual(["human", "steps", "assistant"]);
    expect(groups[1].rows).toHaveLength(3);
  });

  it("aligns chronologically recorded checkpoints to matching human turns", () => {
    const groups = groupTimelineRows([
      { key: "u1", kind: "human", text: "refactor relay heartbeat" },
      { key: "u2", kind: "human", text: "add gzip compression to static files" },
      { key: "u3", kind: "human", status: "sending", text: "optimistic unsent" },
    ]);
    const checkpoints: CheckpointItem[] = [
      { id: "cp-1", seq: 1, prompt: "refactor relay…", filesChanged: 2, additions: 40, deletions: 10, afterRef: "abc" },
      { id: "cp-2", seq: 2, prompt: "add gzip compression", filesChanged: 1, additions: 18, deletions: 2, afterRef: "def" },
    ];

    const matched = matchCheckpointsToGroups(groups, checkpoints);
    expect(matched.get("u1")?.id).toBe("cp-1");
    expect(matched.get("u2")?.id).toBe("cp-2");
    expect(matched.has("u3")).toBe(false);
  });

  it("binds repeated prompts to the latest recorded turns rather than imported history", () => {
    const groups = groupTimelineRows(["old", "first", "second"].map((key) => ({
      key, kind: "human", text: "repeat",
    })));
    const matched = matchCheckpointsToGroups(groups, [1, 2].map((seq) => ({
      id: `cp-${seq}`, seq, prompt: "repeat", filesChanged: 0,
    })));
    expect(matched.has("old")).toBe(false);
    expect(matched.get("first")?.id).toBe("cp-1");
    expect(matched.get("second")?.id).toBe("cp-2");
  });

  it("normalizes both string and object tuning options", () => {
    const fromStrings = normalizeTuningGroup({ items: ["low", "high"], value: "high" });
    expect(fromStrings).toEqual({
      now: "high",
      label: "high",
      items: [
        { id: "low", label: "low" },
        { id: "high", label: "high" },
      ],
    });

    const fromObjects = normalizeTuningGroup({
      now: "200k",
      label: "200K Context",
      items: [{ id: "200k", label: "200K" }],
    });
    expect(fromObjects?.label).toBe("200K Context");
  });

  it("discovers available agents for a workspace respecting cursor availability", () => {
    const overview: OverviewPayload = {
      type: "overview",
      reachable: true,
      cursor: true,
      agents: [
        { id: "claude_code", available: true },
        { id: "codex", available: false },
        { id: "antigravity", available: true },
      ],
      workspaces: [
        { id: "/repo/a", cursor: true, chats: [] },
        { id: "/repo/b", cursor: false, chats: [] },
      ],
    };

    expect(projectAgents(overview, "/repo/a")).toEqual(["cursor", "claude_code", "antigravity"]);
    expect(projectAgents(overview, "/repo/b")).toEqual(["claude_code", "antigravity"]);
  });
});
