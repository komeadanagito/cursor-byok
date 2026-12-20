//! Ranks workspace commands, recent conversations and projects with T3 Code's command palette.
import { copy } from "./copy.js";
import { h, icon } from "./dom.js";
import { foldSearchQuery, rankSearchGroups, scoreSearchTerms, PALETTE_THREAD_LIMIT } from "./palette-search.js";

export function paletteResults(groups, query) {
  const actionsOnly = query.startsWith(">");
  const normalized = foldSearchQuery(actionsOnly ? query.slice(1) : query);
  const active = actionsOnly ? groups.filter(({ group }) => group === "actions") : groups;
  if (!normalized) return active.flatMap(({ group, items, limit }) => items.slice(0, limit).map(item => ({...item,group})));
  const ranked = rankSearchGroups(active, (item, options) => {
    const terms = [item.title, ...(item.terms ?? []).filter(Boolean)];
    const match = scoreSearchTerms(normalized, terms, options);
    return item.current && match ? { ...match, groupQuality: 0 } : match;
  });
  return ranked.flatMap(({group,ranked}) => ranked.map(({item}) => ({...item,group})));
}

export function palette({ actions, projects, threads, chooseProject, select, dialog, openSheet }) {
  const search = h("input", { type: "search", autocomplete: "off", spellcheck: false, role: "combobox",
    "aria-controls": "palette-options", "aria-expanded": "true", "aria-autocomplete": "list",
    "aria-label": copy.commands, placeholder: copy.searchCommands });
  const list = h("div", { class: "sheet-items", id: "palette-options", role: "listbox", "aria-label": copy.commands });
  const groups = [
    { group: "actions", items: actions.filter(Boolean) },
    { group: "threads", limit: PALETTE_THREAD_LIMIT, items: threads.sort((a,b) => Number(a.current) - Number(b.current) || a.ageMinutes - b.ageMinutes)
      .map(item => ({title:item.label || copy.untitled, glyph:"chat", current:item.current, detail:item.project,
        terms:[item.project, copy.agents[item.agent]], run: () => select(item)})) },
    { group: "projects", items: projects.map(({id,title}) => ({
      title, terms:[id], glyph:"folder", detail:copy.newChat, run: () => chooseProject(id),
    })) },
  ];
  let rows = [];
  let active = -1;
  function highlight(next, reveal = false) {
    if (!rows.length) return;
    rows[active]?.setAttribute("aria-selected", "false");
    active = (next + rows.length) % rows.length;
    const row = rows[active];
    search.setAttribute("aria-activedescendant",row.id);
    row.setAttribute("aria-selected", "true");
    if (reveal) row.scrollIntoView({block:"nearest"});
  }
  function render() {
    active = -1;
    search.removeAttribute("aria-activedescendant");
    const results = paletteResults(groups, search.value);
    const content = [];
    rows = results.map(({title, group, detail, glyph, run}, index) => {
      if (results[index-1]?.group !== group) content.push(h("h3", {role:"presentation"}, copy.palette[group]));
      const option = h("button", {type:"button", role:"option", tabindex:"-1", "aria-selected": "false", id:"palette-option-"+index,
        onpointermove: () => highlight(index), onclick: () => { dialog.close(); run(); } },
        icon(glyph), h("span",{},title), detail && h("small",{},detail));
      content.push(option);
      return option;
    });
    list.replaceChildren(...(rows.length ? content : [h("p",{role:"status"},copy.noResults)]));
    list.scrollTop = 0;
    highlight(0);
  }
  search.addEventListener("input", render);
  search.addEventListener("keydown", event => {
    if (event.isComposing || event.keyCode === 229) return;
    if (event.key === "Enter") {
      event.preventDefault();
      if (!event.repeat) rows[active]?.click();
    }
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      highlight(active + (event.key === "ArrowDown" ? 1 : -1), true);
    }
  });
  render();
  openSheet(copy.commands, h("section",{class:"command-palette"},
    h("label",{},icon("search"),search),list));
  search.focus();
}
