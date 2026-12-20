//! Keeps one Git workspace alive while switching between the T3 side panel and its compact sheet.
import { copy } from "./copy.js";
import { h, icon } from "./dom.js";

const MIN_WIDTH = 320;
const CHAT_WIDTH = 416;
const SHEET_BREAKPOINT = 980;

export function panelLayout(viewport, sidebar, desired, expanded = false) {
  const available = viewport - (sidebar ? sidebar : 0);
  const max = available - CHAT_WIDTH;
  const defaultWidth = Math.round(Math.min(580, viewport * .325));
  return {
    sheet: viewport <= SHEET_BREAKPOINT || max < MIN_WIDTH,
    width: expanded ? available : Math.max(MIN_WIDTH, Math.min(max, Number.isFinite(desired) ? desired : defaultWidth)),
    max,
  };
}

export function gitInspector(trigger, dialog, {openSheet, width, save}) {
  const body = document.body;
  const chat = document.getElementById("chat");
  const rail = h("div",{class:"panel-rail",role:"separator",tabindex:"0","aria-controls":"inspector",
    "aria-label":copy.git.resize, "aria-orientation":"vertical", "aria-valuemin":MIN_WIDTH});
  const closeButton = h("button",{class:"plain close-panel",type:"button","aria-label":copy.close,title:copy.close,
    onclick:() => close(true)},icon("cross"));
  const expandButton = h("button",{class:"plain expand-panel",type:"button",onclick:maximize});
  const header = h("header",{class:"inspector-head"},h("h2",{},copy.git.title),expandButton,closeButton);
  const panel = h("aside",{id:"inspector","aria-label":copy.git.title,inert:true},rail,header);
  chat.after(panel);
  let content;
  let expanded = false;
  let drag;
  let frame;
  const layout = (wanted=width) => panelLayout(innerWidth,body.dataset.sidebar === "collapsed"
    ? 0 : parseInt(body.style.getPropertyValue("--sidebar-width")) || 256, wanted, expanded);
  function resize(value) {
    const {width,max} = layout(value);
    body.style.setProperty("--panel-width",width + "px");
    rail.setAttribute("aria-valuenow",width);
    rail.setAttribute("aria-valuemax",max);
  }
  function present() {
    if (!content) return;
    const sheet = layout().sheet;
    if (sheet) expanded = false;
    if (!sheet && dialog.contains(content.root)) dialog.close();
    if (!sheet && content.root.parentElement !== panel) panel.append(content.root);
    if (sheet && content.root.parentElement !== dialog) openSheet(copy.git.title,content.root,{wide:true});
    body.dataset.inspector = sheet ? "sheet" : expanded ? "expanded" : "inline";
    panel.inert = sheet;
    chat.inert = expanded;
    rail.hidden = expanded;
    resize();
    const label = expanded ? copy.git.restore : copy.git.expand;
    expandButton.title = label;
    expandButton.setAttribute("aria-label",label);
    expandButton.setAttribute("aria-pressed",String(expanded));
    expandButton.replaceChildren(icon(expanded ? "minimize" : "expand"));
    trigger.setAttribute("aria-controls",sheet ? "sheet" : "inspector");
    trigger.setAttribute("aria-expanded","true");
  }
  function maximize() {
    if (!content || layout().sheet) return;
    expanded = !expanded;
    present();
    expandButton.focus();
  }
  function close(focus=false) {
    if (!content) return;
    if (dialog.contains(content.root)) dialog.close();
    content = null;
    expanded = false;
    delete body.dataset.inspector;
    trigger.setAttribute("aria-expanded","false");
    panel.inert = true;
    chat.inert = false;
    if (focus) trigger.focus();
    // Keep the last frame during the slide out. Never leave old rows in a subsequent workspace.
    const old = panel.querySelector(".git-panel");
    if (!focus || matchMedia("(prefers-reduced-motion: reduce)").matches) old?.remove();
    else setTimeout(()=>old?.remove(),260);
  }
  dialog.addEventListener("close", () => {
    if (content && !dialog.open && dialog.contains(content.root)) close(true);
  });
  rail.addEventListener("pointerdown", event => {
    if (!event.isPrimary || event.button || drag) return;
    drag = {id:event.pointerId, x:event.clientX, start:layout().width};
    rail.setPointerCapture(event.pointerId);
    body.dataset.resizing = "panel";
  });
  rail.addEventListener("pointermove", event => {
    if (event.pointerId !== drag?.id) return;
    cancelAnimationFrame(frame);
    frame = requestAnimationFrame(() => resize(drag.start + drag.x - event.clientX));
  });
  function commit(value) {
    width = value == null ? null : layout(value).width;
    save(width);
    resize();
  }
  function finish(event) {
    if (event.pointerId !== drag?.id) return;
    cancelAnimationFrame(frame);
    delete body.dataset.resizing;
    if (event.type === "pointerup" && drag.x !== event.clientX) commit(drag.start + drag.x - event.clientX);
    else resize();
    drag = null;
  }
  for (const name of ["pointerup","lostpointercapture","pointercancel"]) rail.addEventListener(name,finish);
  rail.addEventListener("dblclick",()=>commit(null));
  rail.addEventListener("keydown",event => {
    const {width,max} = layout();
    const value = {ArrowLeft:width+16,ArrowRight:width-16,Home:MIN_WIDTH,End:max}[event.key];
    if (value == null) return;
    event.preventDefault();
    commit(value);
  });
  trigger.setAttribute("aria-controls","inspector");
  trigger.setAttribute("aria-expanded","false");
  window.addEventListener("resize", present);
  window.addEventListener("keydown",event=>{
    if (!content || dialog.open || event.defaultPrevented || event.isComposing || event.key !== "Escape") return;
    if (expanded) maximize();
    else if (panel.contains(document.activeElement)) close(true);
  });
  return {
    get visible() {return Boolean(content);},
    get sheetContent() {return content?.root;},
    show(view) {
      close();
      panel.replaceChildren(rail,header);
      content = view;
      present();
      void content.refresh();
    },
    refresh() { if (content) void content.refresh(); },
    close, maximize, present,
  };
}
