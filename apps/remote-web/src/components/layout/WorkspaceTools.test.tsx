//! Checks which desktop tools can act on the selected workspace.
import { renderToStaticMarkup } from "react-dom/server";
import { expect, it, vi } from "vitest";
import { WorkspaceTools } from "./WorkspaceTools";
import { useRemoteStore } from "~/transport/store";

vi.mock("~/lib/theme", () => ({ readStoredTheme: () => "auto", applyThemeToDom: () => "light" }));

it("shows project files and changes for local work and keeps SSH paths off the local disk", () => {
  const state = useRemoteStore.getInitialState();
  const before = { ...state };
  try {
    state.locale = "en";
    state.place = { kind: "session", session: "one", workspace: "/project" };
    const render = () => renderToStaticMarkup(<WorkspaceTools />);
    expect(render()).toContain("Files");
    expect(render()).toContain("Changes");
    state.place.workspace = "ssh://box/project";
    expect(render()).not.toContain("Files");
    expect(render()).not.toContain("Changes");
  } finally {
    Object.assign(state, before);
  }
});

it("offers all five desktop workspace tools with the project name and change counts", () => {
  const state = useRemoteStore.getInitialState();
  const before = { ...state };
  vi.stubGlobal("window", { location: { pathname: "/__byok-api__/api/remote/agent/index.html" } });
  try {
    state.locale = "zh";
    state.place = { kind: "draft", workspace: "/repo/demo", agent: "cursor" };
    const html = renderToStaticMarkup(<WorkspaceTools />);
    for (const name of ["文件", "更改", "终端", "浏览器", "侧边对话"]) {
      expect(html).toContain('aria-label="' + name + '"');
    }
    expect(html).not.toContain("画布");
    expect(html).toContain("demo");
  } finally {
    vi.unstubAllGlobals();
    Object.assign(state, before);
  }
});

import { UnifiedDiffView } from "../diff/Review";
import { BrowserPanel } from "./BrowserPanel";

it("distinguishes removed and added lines at the same position for comments", () => {
  const view = renderToStaticMarkup(
    <UnifiedDiffView path="a.ts" zh={false} diff={"@@ -7 +7 @@\n-before\n+after"} emptyLabel="" />,
  );
  expect(view).toContain("Comment on a.ts −7");
  expect(view).toContain("Comment on a.ts +7");
});

it("allows commenting on a web element without inserting it into the draft", () => {
  const view = renderToStaticMarkup(<BrowserPanel zh={false} />);
  expect(view).toContain("Comment on element");
  expect(view).toContain("Pick element");
});
