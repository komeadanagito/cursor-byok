//! Renders the Git status, unified diff viewer, commit/push bar, worktree cleanup, and turn checkpoints.
import { copy } from "./copy.js";
import { h, icon } from "./dom.js";

export function renderDiffLines(diffText) {
  if (!diffText) return h("p", { class: "git-empty" }, copy.git.emptyDiff);
  const pre = h("pre", { class: "git-diff-code" });
  for (const line of diffText.split("\n")) {
    let cls = "diff-ctx";
    if (line.startsWith("+++") || line.startsWith("---") || line.startsWith("diff --git") || line.startsWith("index ") || line.startsWith("new file")) {
      cls = "diff-meta";
    } else if (line.startsWith("@@")) {
      cls = "diff-hunk";
    } else if (line.startsWith("+")) {
      cls = "diff-add";
    } else if (line.startsWith("-")) {
      cls = "diff-del";
    }
    pre.append(h("span", { class: cls }, `${line}\n`));
  }
  return pre;
}

export function createGitPanel({
  run,
  onToast,
  onStatusUpdate,
  onWorktreeRemoved,
  onCheckpointDiff,
  onCheckpointRevert,
  initialCheckpoints = [],
}) {
  const root = h("div", { class: "git-panel" });
  const state = {
    tab: "changes",
    status: null,
    checkpoints: initialCheckpoints,
    selectedPath: null,
    diff: "",
    truncated: false,
    loadingStatus: false,
    loadingDiff: false,
    committing: false,
    removing: false,
    confirming: false,
    commitMessage: "",
  };

  let revision = 0;
  let diffRequest = 0;

  async function refresh() {
    const current = ++revision;
    diffRequest++;
    state.loadingStatus = true;
    draw();
    const [statusReply, cpReply] = await Promise.all([
      run({ type: "git_status" }),
      run({ type: "checkpoint_list" }),
    ]);
    if (current !== revision) return;
    state.loadingStatus = false;
    if (cpReply.type === "checkpoints") {
      state.checkpoints = cpReply.items ?? [];
    }
    if (statusReply.type === "git_status") {
      state.status = statusReply.status;
      onStatusUpdate?.(statusReply.status, state.checkpoints);
      const files = statusReply.status?.files ?? [];
      if (state.selectedPath && !files.some((f) => f.path === state.selectedPath)) {
        state.selectedPath = null;
      }
      if (!state.selectedPath && files.length > 0) {
        state.selectedPath = files[0].path;
      }
      draw();
      if (statusReply.status?.isRepo && files.length > 0) {
        await loadDiff(state.selectedPath);
      } else {
        state.diff = "";
        state.truncated = false;
        draw();
      }
    } else {
      draw();
    }
  }

  async function loadDiff(path) {
    const request = ++diffRequest;
    state.selectedPath = path;
    state.loadingDiff = true;
    draw();
    const reply = await run({ type: "git_diff", path: path ?? null });
    if (request !== diffRequest) return;
    state.loadingDiff = false;
    state.diff = "";
    state.truncated = false;
    if (reply.type === "git_diff") {
      state.diff = reply.diff ?? "";
      state.truncated = Boolean(reply.truncated);
    }
    draw();
  }

  async function doCommit(push) {
    const message = state.commitMessage.trim();
    if (!message || state.committing) return;
    state.committing = true;
    draw();
    const reply = await run({ type: "git_commit", message, push });
    state.committing = false;
    if (reply.type === "git_commit") {
      state.commitMessage = "";
      onToast(reply.pushed ? copy.git.committedAndPushed(reply.hash) : copy.git.committed(reply.hash));
      await refresh();
    } else {
      draw();
    }
  }

  async function doRemoveWorktree(force) {
    if (state.removing) return;
    if (!state.confirming) {
      state.confirming = true;
      return draw();
    }
    state.confirming = false;
    state.removing = true;
    draw();
    const reply = await run({ type: "worktree_remove", force });
    state.removing = false;
    if (reply.type === "worktree_removed") {
      onToast(copy.git.worktreeRemoved);
      onWorktreeRemoved?.();
    } else {
      draw();
    }
  }

  function renderCheckpointsTab() {
    if (!state.checkpoints.length) {
      return h("p", { class: "git-empty" }, copy.checkpoint.empty);
    }
    return h(
      "div",
      { class: "cp-list" },
      ...[...state.checkpoints].reverse().map((cp) => {
        const meta = !cp.afterRef
          ? copy.checkpoint.inProgress
          : cp.filesChanged > 0
            ? copy.checkpoint.stats(cp.filesChanged, cp.additions, cp.deletions)
            : copy.checkpoint.noChanges;
        return h(
          "div",
          { class: "cp-item" },
          h(
            "div",
            { class: "cp-item-head" },
            h("span", { class: "cp-seq" }, copy.checkpoint.turnLabel(cp.seq)),
            h("span", { class: "cp-stat" }, meta),
          ),
          cp.prompt ? h("p", { class: "cp-prompt" }, cp.prompt) : null,
          h(
            "div",
            { class: "cp-actions" },
            h(
              "button",
              {
                type: "button",
                class: "git-action-btn",
                onclick: () => onCheckpointDiff?.(cp),
              },
              copy.checkpoint.viewDiff,
            ),
            h(
              "button",
              {
                type: "button",
                class: "git-action-btn",
                onclick: () => onCheckpointRevert?.(cp),
              },
              icon("undo"),
              copy.checkpoint.revert,
            ),
          ),
        );
      }),
    );
  }

  function draw() {
    const { status } = state;
    if (state.loadingStatus && !status) {
      root.replaceChildren(h("p", { class: "git-empty" }, copy.loadingFile));
      return;
    }
    if (!status?.isRepo) {
      root.replaceChildren(h("p", { class: "git-empty" }, copy.git.notRepo));
      return;
    }

    if (state.confirming) {
      root.replaceChildren(h("div",{class:"worktree-confirm",role:"alert"},
        h("strong",{},copy.git.confirmRemove),
        status.files.length ? h("p",{},copy.git.discard) : null,
        h("div",{class:"git-commit-actions"},
          h("button",{type:"button",class:"git-action-btn",onclick:()=>{ state.confirming=false;draw(); }},copy.git.cancel),
          h("button",{type:"button",class:"git-action-btn danger",onclick:()=>doRemoveWorktree(status.files.length>0)},copy.git.removeWorktree))));
      return;
    }
    const metaParts = [
      h(
        "span",
        { class: "git-branch" },
        icon("branch"),
        h("span", {}, status.branch || "HEAD"),
        status.ahead ? h("span", { class: "git-sync" }, `↑${status.ahead}`) : null,
        status.behind ? h("span", { class: "git-sync" }, `↓${status.behind}`) : null,
      ),
      status.isWorktree ? h("span", { class: "git-wt-badge" }, "Worktree") : null,
    ];

    const headerActions = h(
      "div",
      { class: "git-meta-actions" },
      status.isWorktree
        ? h(
            "button",
            {
              type: "button",
              class: "git-action-btn danger",
              disabled: state.removing,
              onclick: () => doRemoveWorktree(status.files.length > 0),
            },
            state.removing ? copy.git.removingWorktree : copy.git.removeWorktree,
          )
        : null,
      h(
        "button",
        {
          type: "button",
          class: "git-action-btn",
          disabled: state.loadingStatus,
          onclick: () => refresh(),
        },
        copy.git.refresh,
      ),
    );

    const metaBar = h("div", { class: "git-meta" }, h("div", { class: "git-meta-left" }, metaParts), headerActions);

    const tabs = h(
      "div",
      { class: "git-tabs", role: "tablist" },
      h(
        "button",
        {
          type: "button",
          role: "tab",
          class: "git-tab",
          "aria-selected": String(state.tab === "changes"),
          onclick: () => {
            state.tab = "changes";
            draw();
          },
        },
        copy.checkpoint.tabChanges,
        status.files.length ? h("span", { class: "git-tab-count" }, String(status.files.length)) : null,
      ),
      h(
        "button",
        {
          type: "button",
          role: "tab",
          class: "git-tab",
          "aria-selected": String(state.tab === "checkpoints"),
          onclick: () => {
            state.tab = "checkpoints";
            draw();
          },
        },
        copy.checkpoint.tabCheckpoints(state.checkpoints.length),
      ),
    );

    if (state.tab === "checkpoints") {
      root.replaceChildren(metaBar, tabs, renderCheckpointsTab());
      return;
    }

    if (!status.files.length) {
      root.replaceChildren(metaBar, tabs, h("p", { class: "git-empty" }, copy.git.clean));
      return;
    }

    const fileList = h(
      "div",
      { class: "git-files" },
      h(
        "button",
        {
          type: "button",
          class: "git-file",
          "aria-current": state.selectedPath === null ? "true" : undefined,
          onclick: () => loadDiff(null),
        },
        h("span", { class: "git-file-name" }, copy.git.allFiles(status.files.length)),
      ),
      ...status.files.map((file) =>
        h(
          "button",
          {
            type: "button",
            class: "git-file",
            "aria-current": state.selectedPath === file.path ? "true" : undefined,
            onclick: () => loadDiff(file.path),
          },
          h("span", { class: "git-file-status", "data-status": file.status }, file.status),
          h("span", { class: "git-file-name", title: file.path }, file.path),
          h(
            "span",
            { class: "git-file-stat" },
            file.additions ? h("span", { class: "stat-add" }, `+${file.additions}`) : null,
            file.deletions ? h("span", { class: "stat-del" }, `-${file.deletions}`) : null,
          ),
        ),
      ),
    );

    const diffView = h(
      "div",
      { class: "git-diff-wrap" },
      state.loadingDiff
        ? h("p", { class: "git-empty" }, copy.loadingFile)
        : renderDiffLines(state.diff),
      state.truncated ? h("p", { class: "git-truncated" }, copy.git.truncated) : null,
    );

    const msgInput = h("input", {
      type: "text",
      class: "git-commit-input",
      placeholder: copy.git.commitPlaceholder,
      value: state.commitMessage,
      disabled: state.committing,
      oninput: (e) => {
        state.commitMessage = e.target.value;
        commitBtn.disabled = state.committing || !state.commitMessage.trim();
        pushBtn.disabled = state.committing || !state.commitMessage.trim();
      },
    });
    const commitBtn = h(
      "button",
      {
        type: "submit",
        class: "git-commit-btn",
        disabled: state.committing || !state.commitMessage.trim(),
      },
      copy.git.commit,
    );
    const pushBtn = h(
      "button",
      {
        type: "button",
        class: "git-commit-btn secondary",
        disabled: state.committing || !state.commitMessage.trim(),
        onclick: () => doCommit(true),
      },
      copy.git.commitAndPush,
    );
    const commitForm = h(
      "form",
      {
        class: "git-commit-bar",
        onsubmit: (e) => {
          e.preventDefault();
          doCommit(false);
        },
      },
      msgInput,
      h("div", { class: "git-commit-actions" }, commitBtn, pushBtn),
    );

    root.replaceChildren(metaBar, tabs, h("div", { class: "git-body" }, fileList, diffView), commitForm);
  }

  return { root, refresh };
}
