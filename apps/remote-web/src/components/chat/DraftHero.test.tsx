//! Verifies the draft agent selector exposes the active choice.
import { renderToStaticMarkup } from "react-dom/server";
import { expect, it, vi } from "vitest";
import { DraftHero } from "./NoProjectsHero";
import { useRemoteStore } from "~/transport/store";

vi.mock("~/lib/theme", () => ({ readStoredTheme: () => "auto", applyThemeToDom: () => "light" }));

it("shows Cursor alongside Codex with exactly one active choice", () => {
  const state = useRemoteStore.getInitialState();
  const before = { ...state };
  try {
    state.place = { kind: "draft", workspace: "/repo", agent: "codex" };
    state.overview = {type:"overview", reachable:true, cursor:true, agents:[{id:"codex",available:true}],workspaces:[{id:"/repo",cursor:true,chats:[]}]};
    const html = renderToStaticMarkup(<DraftHero />);
    expect(html).toContain('aria-label="Cursor"');
    expect(html.match(/aria-pressed="true"/g)).toHaveLength(1);
    expect(html).toContain('aria-pressed="false"');
    state.overview.agents = [];
    state.place.agent = "cursor";
    expect(renderToStaticMarkup(<DraftHero />)).toContain("Cursor");
  } finally {
    Object.assign(state, before);
  }
});
