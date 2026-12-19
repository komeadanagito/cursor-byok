//! Shares project actions and search between the phone home tab and the wide sidebar.
import { copy } from "./copy.js";
import { h, icon } from "./dom.js";
import { searchProjects } from "./model.js";
import { desktop } from "./native.js";

const button = (text, action, glyph) => h("button", { type: "button", onclick: action }, icon(glyph), text);

export function wordmark(tag) {
  return h("div", { class: "q-wordmark" }, h("strong", {}, "QueryOne", h("small", {}, "api")), h("span", {}, tag));
}

function chooseRemoteFolder(openSheet, add) {
  const input = h("input", { required: true, autocomplete: "off", autocapitalize: "none", spellcheck: false, placeholder: copy.projectPath });
  const error = h("small", { role: "alert" });
  const submit = h("button", { type: "submit" }, copy.addProject);
  const form = h("form", { class: "project-form" }, h("label", {}, copy.projectPath, input), error, submit);
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (submit.disabled) return;
    submit.disabled = true;
    const reason = await add(input.value.trim(), form);
    submit.disabled = false;
    if (reason) error.textContent = reason;
  });
  openSheet(copy.addProject, form);
  input.focus();
}

export function workspace({ wide, add, scratch, draw, openSheet }) {
  document.body.classList.add("agent-workspace");
  const exit = () => parent.postMessage("exit-agent", location.origin);
  const choose = desktop ? () => parent.postMessage("choose-project", location.origin) : () => chooseRemoteFolder(openSheet, add);
  if (desktop) window.addEventListener("message", (event) => {
    if (event.source === parent && event.origin === location.origin && typeof event.data?.project === "string") add(event.data.project);
  });

  const search = h("input", { type: "search", placeholder: copy.searchProjects, "aria-label": copy.searchProjects, oninput: draw });
  const field = h("label", { class: "project-search" }, icon("search"), search);
  const choices = (name) => h("div", { class: name }, button(copy.addProject, choose, "plus"), button(copy.scratch, scratch, "chat"));
  const actions = choices("project-actions");
  const hero = h("section", { class: "workspace-hero" }, wordmark("Agent"),
    h("h1", {}, copy.taskTitle), h("p", {}, copy.taskHint), choices("hero-actions"));
  const sidebar = document.getElementById("sidebar");
  const home = document.querySelector("#home .page-body");
  const scroll = document.getElementById("scroll");
  if (desktop) {
    sidebar.prepend(h("div", { class: "workspace-brand" }, button(copy.remoteBack, exit, "back"), h("strong", {}, "Agent")));
    const back = button(copy.remoteBack, exit, "back");
    back.className = "exit-agent";
    document.querySelector(".chat-actions").append(back);
  } else {
    sidebar.prepend(h("div", { class: "workspace-brand" }, wordmark("Agent")));
  }

  function layout() {
    if (wide.matches) {
      sidebar.querySelector(".side-top").before(field, actions);
      scroll.before(hero);
    } else {
      home.prepend(hero, field, actions);
    }
  }
  layout();
  wide.addEventListener("change", () => { layout(); draw(); });

  return {
    update(place, overview, online) {
      const empty = !overview?.workspaces.length;
      hero.hidden = wide.matches ? Boolean(place) : !empty;
      actions.hidden = !hero.hidden;
      field.hidden = !wide.matches && empty;
      scroll.hidden = wide.matches && !place;
      document.getElementById("home-lists").hidden = !wide.matches && empty;
      for (const action of [hero, actions]) {
        for (const control of action.querySelectorAll("button")) control.disabled = !online || !overview;
      }
    },
    reset() { search.value = ""; },
    filter(workspaces) { return searchProjects(workspaces, search.value); },
  };
}
