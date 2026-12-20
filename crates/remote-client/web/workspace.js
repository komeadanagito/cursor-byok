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

// The embedding element is accessible only to a same-origin document.
export function chooseDesktopFolder(frame, add) {
  frame.dispatchEvent(new CustomEvent("choose-project", { detail: add }));
}

export function workspace({ wide, add, scratch, draw, openSheet, chooseProject, commands }) {
  document.body.classList.add("agent-workspace");
  document.body.classList.toggle("embedded", desktop);
  const choose = desktop && window.frameElement
    ? () => chooseDesktopFolder(window.frameElement, add)
    : () => chooseRemoteFolder(openSheet, add);

  const search = h("input", {
    type: "search", placeholder: copy.searchProjects, "aria-label": copy.searchProjects,
    oninput: () => { syncKbd(); draw(); },
  });
  const searchFocus = h("button", {
    type: "button", class: "search-focus", tabindex: "-1", "aria-hidden": "true",
    onclick: () => search.focus(),
  }, icon("search"));
  const modLabel = /Mac/.test(navigator.platform) ? "⌘K" : "Ctrl K";
  const paletteKbd = h("button", {
    type: "button", class: "palette-kbd", "aria-label": copy.commands, title: copy.commands,
    "aria-haspopup": "dialog", onclick: commands,
  }, modLabel);
  const syncKbd = () => { paletteKbd.hidden = !wide.matches || Boolean(search.value); };
  const field = h("div", {
    class: "project-search",
    onclick: (event) => { if (!paletteKbd.contains(event.target)) search.focus(); },
  }, searchFocus, search, paletteKbd);
  const addEmpty = button(copy.addProject, choose, "plus");
  addEmpty.classList.add("empty-add");
  const changeProject = h("button", { type:"button", "aria-label":copy.chooseProject, "aria-haspopup":"dialog",
    onclick: (event) => chooseProject(event.currentTarget) }, icon("folder"),h("span"),icon("down"));
  const draftHeading = h("h1",{class:"draft-heading"},h("span",{},copy.draftTitle),changeProject);
  document.querySelector("#dock .column").prepend(draftHeading);
  const choices = (name) => h("div", { class: name }, button(copy.addProject, choose, "plus"), button(copy.scratch, scratch, "chat"));
  const actions = choices("project-actions");
  const hero = h("section", { class: "workspace-hero" },
    h("h1", {}, copy.taskTitle), h("p", {}, copy.taskHint), choices("hero-actions"));
  const sidebar = document.getElementById("sidebar");
  const home = document.querySelector("#home .page-body");
  const scroll = document.getElementById("scroll");
  const heading = h("div", { class: "workspace-brand" },
    h("span", { class: "brand-mark" }, h("strong", {}, "QueryOne"), h("span", {}, "Agent")));
  sidebar.prepend(heading);
  sidebar.querySelector(".side-body").after(addEmpty);

  function layout() {
    search.placeholder = wide.matches ? copy.search : copy.searchProjects;
    syncKbd();
    if (wide.matches) {
      sidebar.querySelector(".side-top").prepend(field);
      sidebar.querySelector(".side-foot").before(actions);
      scroll.before(hero);
    } else {
      home.prepend(hero, field, actions);
    }
  }
  layout();
  wide.addEventListener("change", () => { layout(); draw(); });

  return {
    choose,
    update(place, overview, online) {
      const empty = !overview?.workspaces.length;
      hero.hidden = wide.matches ? Boolean(place) : !empty;
      actions.hidden = !hero.hidden;
      addEmpty.hidden = !wide.matches || !empty || !overview;
      addEmpty.disabled = !online;
      const project = place?.draft && overview?.workspaces.find(({id}) => id === place.draft);
      const title = project?.title ?? "";
      if (changeProject.title !== title) {
        changeProject.title = title;
        changeProject.querySelector("span").textContent = title;
      }
      field.hidden = !wide.matches && empty;
      syncKbd();
      scroll.hidden = wide.matches && !place;
      document.getElementById("home-lists").hidden = !wide.matches && empty;
      for (const action of [hero, actions]) {
        for (const control of action.querySelectorAll("button")) control.disabled = !online || !overview;
      }
    },
    reset() { search.value = ""; syncKbd(); },
    filter(workspaces) { return searchProjects(workspaces, search.value); },
  };
}
