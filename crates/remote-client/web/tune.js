//! Presents the live model catalog, search and supported tuning controls on phone and desktop.
import { rankModelPickerSearch } from "./model-search.js";
import { copy } from "./copy.js";
import { brandOf, logo } from "./brands.js";
import { h, icon, redraw } from "./dom.js";

export const effortName = ({ now, label }) => copy.efforts[now] ?? label ?? copy.usual;
export const contextName = ({ label }) => label ?? copy.usual;

export function filterModels(items, family, query) {
  const brand = item => brandOf(item.name, item.label, item.id) ?? "";
  const candidates = family ? items.filter(item => brand(item) === family) : items;
  return rankModelPickerSearch(candidates, query, item => ({
    name: item.label || item.name || item.id,
    shortName: item.name,
    slug: item.id,
    driverKind: brand(item),
    providerDisplayName: "",
  }));
}

function adjacentModelPickerProvider(providers, selected, direction) {
  const index = providers.indexOf(selected);
  return providers[
    index < 0
      ? direction === 1
        ? 0
        : providers.length - 1
      : (index + direction + providers.length) % providers.length
  ];
}

// Safari's keyboard can reduce and pan the visual viewport without resizing the layout viewport.
function fitPicker(root) {
  const viewport = globalThis.visualViewport;
  if (!viewport) return;
  requestAnimationFrame(() => {
    const dialog = root.closest("dialog");
    if (!dialog?.open) return;
    const fit = () => {
      dialog.style.setProperty("--picker-viewport", `${viewport.height}px`);
      dialog.style.setProperty("--picker-top", `${viewport.offsetTop}px`);
      root.toggleAttribute("data-compact", viewport.height < 425);
    };
    fit();
    // A long translated label can push the saved choice past the edge of a phone's tuning row.
    for (const selected of root.querySelectorAll('[role="radio"][aria-checked="true"]')) {
      const group = selected.parentElement;
      if (group.scrollWidth <= group.clientWidth) continue;
      const row = group.getBoundingClientRect(), item = selected.getBoundingClientRect();
      if (item.right > row.right) group.scrollLeft += Math.ceil(item.right - row.right);
      if (item.left < row.left) group.scrollLeft -= Math.ceil(row.left - item.left);
    }
    viewport.addEventListener("resize", fit);
    viewport.addEventListener("scroll", fit);
    dialog.addEventListener("close", () => {
      viewport.removeEventListener("resize", fit);
      viewport.removeEventListener("scroll", fit);
      dialog.style.removeProperty("--picker-viewport");
      dialog.style.removeProperty("--picker-top");
    }, {once:true});
  });
}

// ModelPickerContent.tsx keeps the keyboard highlight separate from the model selected on the host.
export function modelPicker(items, current, pick, tuning, close) {
  let family = "", selectedId = current, rows = [], active = -1;
  const search = h("input", {
    type:"search", placeholder:copy.searchModels, "aria-label":copy.searchModels,
    role:"combobox", "aria-controls":"model-options", "aria-expanded":"true", "aria-autocomplete":"list",
    autocomplete:"off", autocapitalize:"off", spellcheck:false, enterkeyhint:"go", oninput:render,
  });
  const list = h("div", {class:"sheet-items model-list", id:"model-options", role:"listbox", "aria-label":copy.model});
  const clear = h("button", {type:"button", class:"model-clear plain", "aria-label":copy.clearSearch, onclick:() => {
    search.value = "";
    render();
    search.focus();
  }}, icon("cross"));
  const choose = h("button", {type:"button", class:"model-choose", "aria-label":copy.pickModel, onclick:() => rows[active]?.click()}, copy.pickModel);
  // The first focusable control opens the dialog on touch without invoking the keyboard.
  const header = h("div", {class:"model-header"},
    h("button", {type:"button", class:"model-close plain", "aria-label":copy.close, onclick:close}, icon("cross")),
    h("div", {class:"model-query"}, h("label", {}, icon("search"), search), clear), choose);
  const families = new Map([["", icon("layers")]]);
  for (const { name, label, id } of items) {
    const brand = brandOf(name, label, id);
    if (brand && !families.has(brand)) families.set(brand, logo(name, label, id));
  }
  const buttons = new Map();
  function selectFamily(key) {
    family = key;
    render();
    if (!matchMedia("(pointer: coarse)").matches) search.focus({preventScroll:true});
  }
  for (const [key, mark] of families) {
    const title = key || copy.allModels;
    buttons.set(key, h("button", {
      type:"button", "data-family":key, title, "aria-label":title,
      onclick:() => selectFamily(key),
      onkeydown:event => {
        if (event.key === "ArrowRight") {
          event.preventDefault();
          search.focus();
        }
        if (event.key === "ArrowDown" || event.key === "ArrowUp") {
          event.preventDefault();
          family = adjacentModelPickerProvider([...families.keys()], key, event.key === "ArrowDown" ? 1 : -1);
          render();
          buttons.get(family).focus();
        }
      },
    }, mark));
  }
  const indicator = h("div", {class:"family-indicator", "aria-hidden":"true"});
  const rail = h("div", {class:"families", role:"group", "aria-label":copy.allModels}, indicator, [...buttons.values()]);
  // Hide the provider rail when every model shares one brand (or none), avoiding a redundant single-filter column.
  rail.hidden = families.size <= 2;

  function syncIndicator() {
    const target = buttons.get(family);
    if (!target || rail.hidden) return;
    if (Number.isFinite(target.offsetTop) && Number.isFinite(target.offsetHeight) && target.offsetHeight > 0) {
      const y = Math.round(target.offsetTop + target.offsetHeight / 2 - 9);
      indicator.style.setProperty("--indicator-y", `${y}px`);
    }
  }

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
    for (const [key, button] of buttons) {
      button.setAttribute("aria-pressed", String(key === family));
      button.tabIndex = key === family ? 0 : -1;
    }
    syncIndicator();
    active = -1;
    search.removeAttribute("aria-activedescendant");
    clear.hidden = !search.value;
    const matches = filterModels(items, family, search.value);
    rows = matches.map(({id, label, name}, index) =>
      h("button", {
        type:"button", id:"model-option-" + index, role:"option", tabindex:"-1", "aria-selected":"false",
        "aria-current":selectedId === id ? "true" : undefined, title:label || name || id,
        onpointermove:event => { if (event.pointerType === "mouse") highlight(index); },
        onclick:() => pick(id),
        ondblclick:() => { pick(id); close(); },
      }, logo(name, label, id) ?? icon("cpu"), h("span", {}, label || name || id), selectedId === id ? icon("check") : null));
    list.replaceChildren(...(rows.length ? rows : [h("p", {role:"status"}, copy.noModels)]));
    choose.disabled = !rows.length;
    list.scrollTop = 0;
    const selected = search.value.trim() ? 0 : Math.max(0, matches.findIndex(item => item.id === selectedId));
    highlight(selected);
    if (selected && globalThis.requestAnimationFrame) {
      requestAnimationFrame(() => rows[active]?.scrollIntoView({block:"nearest"}));
    }
  }

  function focusEffort() {
    const level = tuning.querySelector('[role="radio"][aria-checked="true"]:enabled') ?? tuning.querySelector('[role="radio"]:enabled');
    if (!level) return false;
    level.focus({preventScroll:true});
    level.scrollIntoView({block:"nearest",inline:"nearest"});
    return true;
  }

  search.addEventListener("keydown", event => {
    if (event.isComposing || event.keyCode === 229) {
      event.stopPropagation();
      return;
    }
    const plain = !event.altKey && !event.ctrlKey && !event.metaKey;
    if (event.key === "Escape") close();
    else if (event.key === "Enter") {
      if (!event.repeat) rows[active]?.click();
    } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      highlight(active + (event.key === "ArrowDown" ? 1 : -1), true);
    } else if (plain && !rail.hidden && ((event.key === "ArrowLeft" && !event.shiftKey && !search.value) || (event.key === "Tab" && event.shiftKey))) {
      buttons.get(family).focus();
    } else if (plain && !event.shiftKey && event.key === "ArrowRight" &&
        search.selectionStart === search.value.length && search.selectionEnd === search.value.length) {
      if (!focusEffort()) return;
    } else return;
    event.preventDefault();
    event.stopPropagation();
  });

  const root = h("div", {class:"model-picker"}, header, rail, list, tuning);
  // Matches T3 ProviderModelPicker: touch opens focus on the popup itself without raising the keyboard or ringing Close.
  root.tabIndex = -1;
  root.setCurrent = (nextId) => {
    selectedId = nextId;
    render();
  };
  root.focusEffort = focusEffort;
  // Use the full catalog height throughout a search, as in ModelPickerContent.
  const railCount = rail.hidden ? 0 : families.size;
  const groups = tuning.querySelectorAll('[role="radiogroup"]').length;
  const levels = tuning.querySelectorAll('[role="radio"]').length;
  root.style.setProperty("--picker-wide", `${44 + Math.max(32 * Math.max(2, items.length, railCount), 32 * levels + 28 * groups)}px`);
  root.style.setProperty("--picker-narrow", `${56 + 48 * Math.max(2, items.length, railCount) + 48 * groups}px`);
  root.addEventListener("keydown", event => {
    if (event.altKey || event.ctrlKey || event.metaKey || !tuning.contains(event.target)) return;
    if (event.key === "ArrowLeft") search.focus();
    else if (event.key === "Escape") close();
    else if (event.key === "Enter") {
      if (!event.repeat) {
        event.target?.click?.();
        close();
      }
    } else if (event.key === "ArrowUp" || event.key === "ArrowDown") {
      const radioRows = [...tuning.querySelectorAll('[role="radio"]:enabled')];
      const step = event.key === "ArrowDown" ? 1 : -1;
      radioRows[(radioRows.indexOf(event.target) + step + radioRows.length) % radioRows.length]?.focus();
    } else return;
    event.preventDefault();
    event.stopPropagation();
  });
  render();
  if (globalThis.requestAnimationFrame) requestAnimationFrame(syncIndicator);
  fitPicker(root);
  return root;
}

/** Rising bars, filled up to the level; `levels` may say null while nothing is set. */
export function bars(count, at) {
  const root = h("span", { class: "bars", "aria-hidden": "true" }, Array.from({ length: count }, (_, index) => h("i", { "data-on": index <= at ? "" : undefined })));
  [...root.children].forEach((bar, index) => bar.style.setProperty("--level", (index + 1) / count));
  return root;
}

export const levelOf = ({ items, now }) => items.findIndex(({ id }) => id === now);

/** Only what the computer was told is ticked, so the list and the chip below never disagree. */
function choices(title, { items, now }, name, mark, pick) {
  return [
    h("h3", {}, title),
    h("div", { class: "sheet-items", role: "radiogroup", "aria-label": title }, items.map((item, index) =>
      h("button", { type: "button", role: "radio", "aria-checked": String(item.id === now), onclick: () => item.id === now || pick(item.id) }, mark(index), h("span", {}, name(item)), item.id === now ? icon("check") : null),
    )),
  ];
}

/** `pick(kind, id)`; drawn again only when what is set or can be set changed. */
export function drawTune(root, tuning, pick) {
  const { effort, context } = tuning ?? {};
  const focused = document.activeElement;
  const group = root.contains(focused) && focused.closest('[role="radiogroup"]')?.getAttribute("aria-label");
  redraw(root, JSON.stringify([effort, context]), () => [
    effort ? choices(copy.effort, effort, ({ id, label }) => copy.efforts[id] ?? label, (index) => bars(effort.items.length, index), (id) => pick("effort", id)) : null,
    context ? choices(copy.context, context, ({ label }) => label, () => null, (id) => pick("context", id)) : null,
  ].flat());
  if (group && !root.contains(focused)) {
    const selected = Array.from(root.querySelectorAll('[role="radiogroup"]')).find(row => row.getAttribute("aria-label") === group);
    selected?.querySelector('[aria-checked="true"]')?.focus();
  }
}
