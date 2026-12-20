//! Renders the Rust Markdown blocks and copies their unformatted source using T3's code block controls.
import { copy } from "./copy.js";
import { h, icon } from "./dom.js";
import { fenceHeader } from "./timeline.js";
import { words } from "./timelineCopy.js";

// A block can still be streaming when the user clicks its button.
export function copyButton(source, label = copy.copyMessage) {
  const message = label === copy.copyMessage;
  const button = h("button", { type: "button", class: message ? "message-copy" : "copy" });
  let timer;
  const show = (text, mark) => {
    button.setAttribute("aria-label", text);
    button.title = text;
    button.dataset.feedback = mark;
    button.replaceChildren(icon(mark), text === copy.copyFailed ? text : "");
  };
  show(label, "copy");
  button.addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(typeof source === "function" ? source() : source);
      show(copy.copied, "check");
    } catch {
      show(copy.copyFailed, "alert");
    }
    clearTimeout(timer);
    timer = setTimeout(() => show(label, "copy"), 1500);
  });
  return button;
}

// Keep the original text node and the selection inside its settled prefix.
export function writeText(element, text) {
  const node = element.firstChild;
  if (node?.nodeType === Node.TEXT_NODE && node === element.lastChild && text.startsWith(node.data)) {
    if (node.length !== text.length) node.appendData(text.slice(node.length));
  } else element.textContent = text;
}

// T3 MarkdownCodeBlockFrame gives the title, wrapping and copy controls their own row.
function codeBlock(item, existing) {
  if (existing?.classList.contains("code") && existing.info === item.info) {
    writeText(existing.querySelector("pre"), item.text);
    return existing;
  }
  const { language, title } = fenceHeader(item.info);
  const pre = h("pre", { tabindex: "0" }, item.text);
  const wrap = h("button", { type: "button", class: "code-wrap", "aria-pressed": "true" }, words.wrap);
  const frame = h("div", { class: "code", dir: "ltr", "data-language": language, "data-wrap": "true" },
    h("div", { class: "code-header" },
      title ? icon("file") : null,
      h("span", { class: "code-title", title: title ?? language }, title ?? language),
      wrap,
      copyButton(() => pre.textContent, words.code),
    ), pre);
  frame.info = item.info;
  wrap.addEventListener("click", () => {
    frame.dataset.wrap = String(frame.dataset.wrap !== "true");
    wrap.setAttribute("aria-pressed", frame.dataset.wrap);
  });
  return frame;
}

const runs = list => list.map(run => {
  const tag = { code: "code", strong: "strong", em: "em" }[run.style];
  return tag ? h(tag, {}, run.text) : run.text;
});

function block(item, existing) {
  switch (item.kind) {
    case "code":
      return codeBlock(item, existing);
    case "heading":
      return h("h2", {}, runs(item.runs));
    case "quote":
      return h("blockquote", {}, runs(item.runs));
    case "item":
      return h("div", { class: "item", "data-depth": String(Math.min(item.depth, 3)) },
        h("span", { class: "marker", "aria-hidden": "true" }, item.marker), h("div", {}, runs(item.runs)));
    case "table": {
      const [head, ...body] = item.rows;
      const cells = (row, tag) => h("tr", {}, row.map(cell => h(tag, {}, cell)));
      return h("div", { class: "table", tabindex: "0" }, h("table", {}, h("thead", {}, cells(head ?? [], "th")), h("tbody", {}, body.map(row => cells(row, "td")))));
    }
    default:
      if (existing?.tagName === "P" && item.runs.length === 1 && !item.runs[0].style) {
        writeText(existing, item.runs[0].text);
        return existing;
      }
      return h("p", {}, runs(item.runs));
  }
}

export function renderAnswer(element, { rows, copy: source, streaming = false }) {
  const root = element ?? h("div", { class: "prose md" });
  if (root.dataset) {
    if (streaming) root.dataset.streaming = "true";
    else delete root.dataset.streaming;
  }
  const [message] = rows;
  const blocks = message.blocks ?? [];
  blocks.forEach((item, index) => {
    const signature = JSON.stringify(item);
    const old = root.children[index];
    if (old?.drawn === signature) return;
    const next = block(item, old);
    next.drawn = signature;
    if (!old) root.append(next);
    else if (next !== old) old.replaceWith(next);
  });
  while (root.children.length > blocks.length) root.lastElementChild.remove();
  if (source) root.append(copyButton(source));
  return root;
}
