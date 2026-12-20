//! Keeps T3 queued messages and their in-progress edits scoped to a QueryOne conversation.
import { h, icon, svg } from "./dom.js";
import { queueCopy as words } from "./queuedCopy.js";

// QueuedRunsControl.tsx leaves the third row for the disclosure on a long queue.
const QUEUE_VISIBLE_ROWS = 3;

export function visibleQueuedMessages(items, showAll) {
  const collapsible = items.length > QUEUE_VISIBLE_ROWS;
  return collapsible && !showAll ? items.slice(0, QUEUE_VISIBLE_ROWS - 1) : items;
}

// T3 threadWorkflows.ts. Null appends, undefined disables a move.
export function queuedRunMoves(queued, index) {
  if (queued.length < 2 || !queued[index]) return [];
  return [
    { id: "moveUp", title: words.up, beforeRunId: queued[index - 1]?.id },
    {
      id: "moveDown",
      title: words.down,
      beforeRunId: queued[index + 1] ? (queued[index + 2]?.id ?? null) : undefined,
    },
  ];
}

export function dropBefore(items, from, to) {
  if (from === to || !items[from] || !items[to]) return undefined;
  return items[to + (from < to ? 1 : 0)]?.id ?? null;
}

function hasContent(item, text) {
  return item.images > 0 || Boolean(text.trim());
}

export function queuedEditError(items, id, text) {
  const target = items.find(item => item.id === id);
  if (!target || !hasContent(target, text)) return "gone";
  const encoder = new TextEncoder();
  const bytes = items.reduce((sum, item) => sum + encoder.encode(item.id === id ? text : item.text).length, 0);
  return bytes > 256 * 1024 ? "queue_full" : null;
}

// queuedMessageEdit.ts delegates a disappearing run to queuedRunEdit.ts.
function resolveQueuedEditExit(input) {
  if (!input.editChanged) return "clean";
  return input.threadDraftEmpty ? "kept" : "discarded";
}

function button(title, click, content, disabled = false) {
  return h("button", { type:"button", "aria-label":title, title, onclick:click, disabled }, content);
}

function gripIcon() {
  return svg("icon", "0 0 20 20", [5,10,15].flatMap(cy =>
    [7.5,12.5].map(cx => ["circle", { cx, cy, r:1.25, fill:"currentColor", stroke:"none" }])));
}

export function createQueued(container, { request, inform, recover }) {
  const list = h("ol", { id:"queued-list" });
  const heading = h("div", { class:"queue-heading" });
  const count = h("span", { "aria-live":"polite", "aria-atomic":"true" });
  container.setAttribute("data-thread-queue", "true");
  container.setAttribute("role", "region");
  container.replaceChildren(heading, list);
  container.hidden = true;
  let session = null, items = [], paused = false, readOnly = false, asked = false, stopping = false;
  let showAll = false, pending = null, edit = null, drag = null;
  const suspended = new Map();

  function resetView() {
    stopDrag();
    session = pending = edit = null;
    items = [];
    showAll = false;
    container.hidden = true;
    heading.replaceChildren();
    list.replaceChildren();
    list.scrollTop = 0;
  }

  function clear() {
    suspended.clear();
    resetView();
  }

  function watchEdit() {
    // A save owns this decision until its acknowledgement. The queue update can arrive first.
    if (!edit || pending?.type === "queue_edit" || items.some(row => row.id === edit.id && row.text === edit.original)) return;
    const { original, field } = edit;
    const text = field.value;
    edit = null;
    const editChanged = text !== original && Boolean(text.trim());
    const result = resolveQueuedEditExit({ editChanged, threadDraftEmpty:editChanged && recover?.(session, text) });
    if (result !== "clean") inform(words[result]);
  }

  function draw(sessionId, status) {
    if (session !== sessionId) {
      if (session && (edit || pending)) suspended.set(session, { edit, pending, showAll });
      resetView();
      session = sessionId;
      if (suspended.has(session)) {
        ({ edit, pending, showAll } = suspended.get(session));
        suspended.delete(session);
      }
    }
    if (!session || !Array.isArray(status?.queued) || (status.session && status.session !== session)) {
      container.hidden = true;
      return;
    }
    const next = status.queued;
    const question = Boolean(status.asked?.length);
    // Stop pauses the queue before the agent finishes exiting the interrupted turn.
    const waiting = Boolean(status.queuePaused && status.running);
    if ((!edit || items.length) && container.hidden === !next.length && paused === Boolean(status.queuePaused) &&
        asked === question && stopping === waiting && readOnly === Boolean(status.readOnly) && items.length === next.length &&
        items.every((item, i) => item.id === next[i].id && item.text === next[i].text && item.images === next[i].images)) return;
    stopDrag();
    items = next;
    paused = Boolean(status.queuePaused);
    stopping = waiting;
    readOnly = Boolean(status.readOnly);
    asked = question;
    if (readOnly) edit = null;
    watchEdit();
    render();
  }

  function focusedAction() {
    const control = document.activeElement;
    const row = control?.closest?.("[data-queue-id]");
    return row && { id:row.dataset.queueId, label:control.getAttribute("aria-label") };
  }

  function restoreFocus(target) {
    if (!target || document.activeElement !== document.body) return;
    const row = Array.from(list.children).find(item => item.dataset.queueId === target.id);
    if (!row) return;
    const controls = Array.from(row.querySelectorAll("button:enabled"));
    const focused = controls.find(button => button.getAttribute("aria-label") === target.label);
    (focused ?? controls[0])?.focus();
  }

  async function submit(command) {
    if (pending || readOnly || !session) return;
    const owner = session;
    const focus = command.type === "queue_edit" ? {id:command.id, label:words.edit} : focusedAction();
    pending = command;
    render();
    let reply;
    try {
      reply = await request(command);
    } catch {
      reply = null;
    }
    // A save outlives the view that initiated it. Its result only owns that exact edit.
    if (owner !== session) {
      const other = suspended.get(owner);
      if (other?.pending !== command) return;
      other.pending = null;
      if (!other.edit || reply?.type === "done") suspended.delete(owner);
      return;
    }
    if (pending !== command) return;
    pending = null;
    if (reply?.type === "done") {
      if (command.type === "queue_edit") edit = null;
    } else {
      const code = reply?.code;
      inform(code === "queue_full" || code === "gone" ? words[code] : words.failed);
    }
    watchEdit();
    render();
    if (edit && document.activeElement === document.body) edit.field.focus();
    else restoreFocus(focus);
  }

  function move(index, beforeId) {
    if (beforeId === undefined || pending || edit || !items[index]) return;
    if (!showAll && index === QUEUE_VISIBLE_ROWS - 2 && beforeId !== items[index - 1]?.id) showAll = true;
    return submit({type:"queue_move", id:items[index].id, beforeId});
  }

  function stopDrag() {
    if (!drag) return;
    drag.row.removeAttribute("data-dragging");
    drag.marker?.removeAttribute("data-drop");
    drag = null;
  }

  function grip(row, index, moves, disabled) {
    const handle = button(words.drag, () => handle.focus(), gripIcon(), disabled);
    handle.className = "queue-grip";
    handle.setAttribute("aria-keyshortcuts", "ArrowUp ArrowDown");
    handle.addEventListener("keydown", event => {
      if (event.key === "Escape") return stopDrag();
      if (event.key !== "ArrowUp" && event.key !== "ArrowDown") return;
      event.preventDefault();
      if (!event.repeat) return move(index, moves[event.key === "ArrowUp" ? 0 : 1].beforeRunId);
    });
    handle.addEventListener("pointerdown", event => {
      if (event.button !== 0 || drag || pending || edit) return;
      handle.setPointerCapture(event.pointerId);
      drag = { row, pointer:event.pointerId, from:index, to:index };
      row.setAttribute("data-dragging", "true");
    });
    handle.addEventListener("pointermove", event => {
      if (drag?.pointer !== event.pointerId) return;
      const y = event.clientY;
      const area = list.getBoundingClientRect();
      if (y < area.top + 18 || y > area.bottom - 18) list.scrollTop += y < area.top + 18 ? -12 : 12;
      const rows = Array.from(list.children);
      const to = rows.findIndex(item => item.getBoundingClientRect().bottom > y);
      drag.to = to === -1 ? rows.length - 1 : to;
      drag.marker?.removeAttribute("data-drop");
      drag.marker = rows[drag.to];
      if (drag.to !== drag.from) drag.marker.setAttribute("data-drop", drag.to > drag.from ? "after" : "before");
    });
    handle.addEventListener("pointerup", event => {
      if (drag?.pointer !== event.pointerId) return;
      const target = dropBefore(items, drag.from, drag.to);
      stopDrag();
      return move(index, target);
    });
    handle.addEventListener("lostpointercapture", stopDrag);
    handle.addEventListener("pointercancel", stopDrag);
    return handle;
  }

  function begin(item) {
    if (asked || edit || pending || readOnly) return;
    const field = h("textarea", { rows:2, "aria-label":words.edit, dir:"auto" });
    field.value = item.text;
    const save = () => {
      if (!edit || pending || asked || !hasContent(item, field.value)) return;
      const error = queuedEditError(items, item.id, field.value);
      if (error) return inform(words[error]);
      return submit({type:"queue_edit", id:item.id, text:field.value});
    };
    const cancel = () => {
      if (pending) return;
      edit = null;
      render();
      restoreFocus({id:item.id, label:words.edit});
    };
    const saveButton = button(words.save, save, words.save);
    const cancelButton = button(words.cancel, cancel, words.cancel);
    field.addEventListener("input", () => { saveButton.disabled = !hasContent(item, field.value) || asked || Boolean(pending); });
    field.addEventListener("keydown", event => {
      if (event.isComposing || event.keyCode === 229 || event.repeat) return;
      if (event.key === "Escape") cancel();
      else if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) save();
      else return;
      event.preventDefault();
    });
    edit = {id:item.id, original:item.text, field, saveButton, cancelButton};
    render();
    field.focus();
  }

  function renderRow(item, index) {
    const editing = edit?.id === item.id;
    const images = item.images > 0 ? h("span", {class:"queue-images"}, words.images(item.images)) : null;
    const row = h("li", {
      "aria-label":words.position(index + 1, items.length),
      "aria-posinset":index + 1, "aria-setsize":items.length,
      "aria-current":editing ? "true" : null,
      "data-queue-id":item.id,
    });
    if (editing) {
      edit.field.readOnly = Boolean(pending) || asked;
      edit.cancelButton.disabled = Boolean(pending);
      edit.saveButton.disabled = Boolean(pending) || asked || !hasContent(item, edit.field.value);
      row.append(edit.field, h("div", {class:"queue-editor-actions"}, images, edit.cancelButton, edit.saveButton));
      return row;
    }
    const disabled = Boolean(edit || pending);
    const moves = readOnly ? [] : queuedRunMoves(items, index);
    if (moves.length) row.append(grip(row, index, moves, disabled));
    const caption = item.text.trim() ? h("span", {class:"queue-preview", dir:"auto"}, item.text) : null;
    row.append(h("div", {class:"queue-content"}, images, caption));
    if (readOnly) return row;
    const editButton = button(words.edit, () => begin(item), icon("edit"), disabled || asked);
    if (asked) editButton.title = words.answer;
    row.append(h("div", {class:"queue-actions"},
      moves.map(({title, beforeRunId}, i) => button(title, () => move(index, beforeRunId), icon(i ? "down" : "up"), disabled || beforeRunId === undefined)),
      caption && editButton,
      button(words.remove, () => submit({type:"queue_remove", id:item.id}), icon("cross"), disabled)));
    return row;
  }

  function render() {
    const focused = document.activeElement;
    const editing = edit && focused === edit.field;
    const focus = focusedAction();
    container.hidden = items.length === 0;
    if (container.hidden) {
      list.replaceChildren();
      heading.replaceChildren();
      showAll = false;
      return;
    }
    const title = words.count(items.length);
    if (count.textContent !== title) count.textContent = title;
    container.setAttribute("aria-label", title);
    container.setAttribute("aria-busy", String(Boolean(pending)));
    heading.replaceChildren(icon("clock"), count);
    if (paused) {
      heading.append(h("span", {class:"queue-paused"}, words.paused));
      if (!readOnly) heading.append(button(words.resume, () => submit({type:"queue_resume"}), words.resume, Boolean(pending || edit || asked || stopping)));
    }
    if (edit && items.findIndex(item => item.id === edit.id) >= QUEUE_VISIBLE_ROWS - 1) showAll = true;
    if (items.length > QUEUE_VISIBLE_ROWS) {
      const text = showAll ? words.less : words.show(items.length);
      const toggle = button(text, () => { showAll = !showAll; render(); }, text, Boolean(edit));
      toggle.setAttribute("aria-expanded", String(showAll));
      toggle.setAttribute("aria-controls", list.id);
      toggle.addEventListener("pointerdown", event => event.preventDefault());
      heading.append(toggle);
    }
    list.replaceChildren(...visibleQueuedMessages(items, showAll).map(renderRow));
    if (editing) focused.focus({preventScroll:true});
    else if (!pending) restoreFocus(focus);
  }

  return { draw, clear };
}
