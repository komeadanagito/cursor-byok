//! Searches the attached project and previews a selected file without granting a URL access to it.
import { copy } from "./copy.js";
import { h, icon } from "./dom.js";
import { fileSearch, fileWords as words, resultList } from "./suggestions.js";

export function decodePreview({contentType,bodyBase64,truncated}) {
  try {
    const bytes = Uint8Array.from(atob(bodyBase64), c => c.charCodeAt(0));
    if (contentType.split(";")[0] === "text/plain") return {text:new TextDecoder().decode(bytes)};
    if (!truncated && /^image\/(png|jpeg|gif|webp)$/.test(contentType)) {
      return {blob:new Blob([bytes], {type:contentType})};
    }
  } catch { /* Treat invalid or interrupted transfers as missing. */ }
  return null;
}

export function projectFiles({ dialog, openSheet, request, attach, current }) {
  async function preview(item, insert = attach) {
    const { path } = item;
    const loading = h("p",{role:"status"},copy.loadingFile);
    const content = h("div",{class:"file-preview"},h("div",{class:"file-preview-tools"},
      h("span",{title:path,dir:"auto"},path),
      h("button",{class:"pill",type:"button",onclick:() => { dialog.close(); insert(item); }},icon("plus"),words.mention)),
      loading);
    openSheet(words.preview,content);
    const reply = await request({type:"project_preview",path});
    if (!dialog.open || !content.isConnected) return;
    const decoded = reply.type === "project_preview" && reply.path === path && decodePreview(reply);
    if (!decoded) {
      loading.textContent = copy.fileMissing;
      return;
    }
    if (decoded.blob) {
      const image = h("img",{class:"file-image",alt:path});
      const url = URL.createObjectURL(decoded.blob);
      image.onload = image.onerror = () => URL.revokeObjectURL(url);
      image.src = url;
      loading.replaceWith(image);
    } else {
      loading.replaceWith(h("pre",{class:"file-content output",tabindex:0},decoded.text));
      if (reply.truncated) content.append(h("small",{},words.partial));
    }
  }

  function open() {
    const initial = current();
    if (!initial) return;
    const input = h("input",{type:"search", autocomplete:"off", "aria-label":words.file, placeholder:words.prompt, spellcheck:false});
    const root = h("section",{id:"file-results",class:"file-options"});
    const close = () => dialog.close();
    function choose(item) {
      if (initial !== current()) return close();
      close();
      attach(item);
    }
    const list = resultList(root,input,{choose,preview,close});
    const search = fileSearch(query => request({type:"project_files",query}),list.render);
    let timer;
    function start() {
      list.render([],false,words.loading);
      void search.start(input.value);
    }
    input.addEventListener("keydown",list.key);
    input.addEventListener("input",() => {
      search.cancel();
      clearTimeout(timer);
      list.render([],false,words.loading);
      timer = setTimeout(start,90);
    });
    const sheet = h("div",{class:"file-picker"},h("label",{},icon("search"),input),root,h("small",{},words.instructions));
    dialog.addEventListener("close",() => { clearTimeout(timer); search.cancel(); },{once:true});
    openSheet(words.file,sheet);
    input.focus();
    start();
  }
  return {open,preview};
}
