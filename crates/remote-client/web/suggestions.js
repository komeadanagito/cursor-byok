//! Applies T3 file mentions and local slash commands only at the caret that requested them.
import { detectComposerTrigger, isTriggerAtPromptStart, replaceTextRange, serializeComposerFileLink } from "./composer-trigger.js";
import { copy, locale } from "./copy.js";
import { h, icon } from "./dom.js";

const words = locale === "pt-BR" ? {
  add: "Adicionar arquivo ou usar comando", file: "Buscar arquivos no projeto", commands: "Inserir comando", mention: "Mencionar arquivo",
  preview: "Visualizar arquivo", partial: "Conteúdo parcial", loading: "Buscando…", empty: "Nenhum arquivo encontrado",
  prompt: "Nome ou caminho", plan: "Mudar para o modo de planejamento", standard: "Voltar ao modo padrão",
  instructions:"Selecione o arquivo para mencioná-lo ou toque na lupa para visualizar", limited:"Refine a busca para ver mais arquivos",
} : locale === "zh-CN" ? {
  add: "添加文件或使用命令", file: "查找项目文件", commands: "输入命令", mention: "引用文件",
  preview: "预览文件", partial: "只显示部分内容", loading: "正在查找…", empty: "没有匹配的文件",
  prompt: "输入名称或路径", plan: "切换到计划模式", standard: "恢复默认模式",
  instructions:"选择文件引用，点击放大镜预览", limited:"缩小搜索范围查看更多文件",
} : {
  add: "Add a file or use a command", file: "Find project files", commands: "Insert command", mention: "Reference file",
  preview: "Preview file", partial: "Showing partial content", loading: "Searching…", empty: "No matching files",
  prompt: "Name or path", plan: "Switch to plan mode", standard: "Restore default mode",
  instructions:"Select to reference, use search to preview", limited:"Narrow your search for more files",
};
export const fileWords = words;

const commands = [
  { id:"model", label:copy.pickModel, mark:"cpu" },
  { id:"mode", label:copy.mode, mark:"infinity" },
  { id:"plan", label:words.plan, mark:"layers" },
  { id:"default", label:words.standard, mark:"undo" },
  { id:"clear", label:copy.newChat, mark:"compose" },
  { id:"diff", label:copy.git.title, mark:"diff" },
];

export function matchingCommands(query) {
  const term = query.toLowerCase();
  return commands.filter(({ id,label }) => id.startsWith(term) || label.toLowerCase().includes(term));
}

export function triggerFor(text, start, end) {
  if (start !== end) return null;
  const trigger = detectComposerTrigger(text,start);
  if (!trigger) return null;
  if (trigger.kind !== "path" && (trigger.kind !== "slash-command" || !isTriggerAtPromptStart(text,trigger))) return null;
  return { ...trigger, expected:text.slice(trigger.rangeStart,trigger.rangeEnd) };
}

export function applySuggestion(text, trigger, item) {
  const { rangeStart, rangeEnd, expected } = trigger;
  if (text.slice(rangeStart,rangeEnd) !== expected) return null;
  // ChatComposer.onSelectComposerItem and extendReplacementRangeForTrailingSpace.
  const replacement = item.path ? serializeComposerFileLink(item.path) + " " : "";
  const end = (replacement.endsWith(" ") && text[rangeEnd] === " ") ? rangeEnd + 1 : rangeEnd;
  return replaceTextRange(text,rangeStart,end,replacement);
}

export function fileSearch(search, show) {
  let revision = 0;
  return {
    cancel() { revision++; },
    async start(query) {
      const version = ++revision;
      const reply = await search(query);
      if (version !== revision) return;
      if (reply.type === "project_files") show(reply.entries, reply.truncated);
      else show([],false,reply.message || copy.fileMissing);
    },
  };
}

export function listKey(event, count, selected) {
  if (event.isComposing || event.keyCode === 229 || event.shiftKey || event.altKey || event.metaKey || event.ctrlKey) return null;
  if (event.key === "Escape") return "close";
  if (!count) return null;
  if (!event.repeat && (event.key === "Enter" || event.key === "Tab")) return "choose";
  if (event.key === "ArrowDown") return (selected + 1) % count;
  if (event.key === "ArrowUp") return (selected + count - 1) % count;
  return null;
}

// The command dialog and the inline list keep keyboard focus in the original input.
export function resultList(root, field, { choose, preview, close }) {
  let selected = 0;
  let items = [];
  const entries = h("div", { role:"listbox", id:root.id + "-options", "aria-label":words.add });
  const message = h("small", { role:"status" });
  root.replaceChildren(entries,message);
  field.setAttribute("aria-controls",entries.id);
  field.setAttribute("aria-autocomplete","list");
  const highlight = (index, scroll) => {
    entries.children[selected]?.setAttribute("aria-selected","false");
    selected = index;
    const row = entries.children[index];
    if (!row) return field.removeAttribute("aria-activedescendant");
    row.setAttribute("aria-selected","true");
    field.setAttribute("aria-activedescendant",row.id);
    if (scroll) row.scrollIntoView({block:"nearest"});
  };
  const clear = () => {
    root.hidden = true;
    items = [];
    entries.replaceChildren();
    field.removeAttribute("aria-activedescendant");
  };
  const render = (results, truncated = false, error = "") => {
    items = results;
    root.hidden = false;
    entries.replaceChildren(...items.map((item,index) => {
      const folder = item.kind === "directory";
      const title = item.path || "/" + item.id;
      const select = h("button", { type:"button", tabindex:-1, title, onclick:() => choose(item) },
        icon(item.mark || (folder ? "folder" : "file")), h("span", {dir:"auto"},title), item.label && h("small",{},item.label));
      // Leaving focus on the editor keeps the soft keyboard and selection intact.
      const row = h("div", { class:"result", role:"option", id:entries.id + "-" + index, "aria-selected":"false",
        onmousedown:event => event.preventDefault(),
        onpointermove:event => { if (event.pointerType === "mouse" && selected !== index) highlight(index,false); },
      },select);
      if (!folder && item.path) {
        row.append(h("button", { type:"button", class:"preview", "aria-label":words.preview + " " + title,
          title:words.preview, onclick:() => preview(item) }, icon("search")));
      }
      return row;
    }));
    entries.scrollTop = 0;
    message.textContent = error || (truncated ? words.limited : items.length ? "" : words.empty);
    message.hidden = !message.textContent;
    highlight(0,false);
  };
  function key(event) {
    if (root.hidden) return;
    const action = listKey(event,items.length,selected);
    if (action === null) return;
    event.preventDefault();
    event.stopImmediatePropagation();
    if (action === "close") close();
    else if (action === "choose") choose(items[selected]);
    else highlight(action,true);
  }
  return { clear, render, key };
}

export function inlineSuggestions(root, field, { request, command, preview, active }) {
  let trigger, timer, composing = false;
  const list = resultList(root,field,{ choose, preview: item => preview(item,choose), close });
  const search = fileSearch(query => request({type:"project_files",query}),list.render);

  function close() {
    trigger = null;
    clearTimeout(timer);
    search.cancel();
    list.clear();
  }

  function choose(item) {
    if (!trigger || !active()) return close();
    const edit = applySuggestion(field.value,trigger,item);
    close();
    if (!edit) return;
    field.focus();
    field.value = edit.text;
    field.setSelectionRange(edit.cursor,edit.cursor);
    field.dispatchEvent(new Event("input",{bubbles:true}));
    if (item.id) command(item.id);
  }

  function update() {
    close();
    if (composing || !active()) return;
    trigger = triggerFor(field.value,field.selectionStart,field.selectionEnd);
    if (!trigger) return;
    if (trigger.kind === "slash-command") {
      const items = matchingCommands(trigger.query);
      if (items.length) list.render(items);
      return;
    }
    timer = setTimeout(() => {
      list.render([],false,words.loading);
      void search.start(trigger.query);
    },90);
  }

  field.addEventListener("keydown",list.key,true);
  field.addEventListener("input",update);
  field.addEventListener("click",update);
  field.addEventListener("compositionstart",() => { composing = true; close(); });
  field.addEventListener("compositionend",() => { composing = false; update(); });
  field.addEventListener("keyup",event => {
    if (["ArrowLeft","ArrowRight","Home","End"].includes(event.key)) update();
  });
  document.addEventListener("pointerdown",event => {
    if (event.target !== field && !root.contains(event.target) && !event.target.closest("dialog")) close();
  });
  return { close };
}
