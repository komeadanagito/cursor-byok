//! Verifies vendor brand resolution for models used by Cursor, Claude Code, Codex, and Antigravity.
import { describe, expect, it } from "vitest";

import { brandOf } from "./AgentIcon";

describe("model brand matching", () => {
  it("resolves primary model families accurately", () => {
    expect(brandOf("claude-opus-4-6")).toBe("claude");
    expect(brandOf("gpt-5.4")).toBe("openai");
    expect(brandOf("codex")).toBe("openai");
    expect(brandOf("gemini-3-pro")).toBe("gemini");
    expect(brandOf("deepseek-r1")).toBe("deepseek");
    expect(brandOf("qwen3-coder")).toBe("qwen");
    expect(brandOf("unknown-local-model")).toBeNull();
  });
});
