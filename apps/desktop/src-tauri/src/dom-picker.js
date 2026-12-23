//! Reports one unique CSS path without triggering the selected link or button.
(report) => {
  const key = Symbol.for("queryone.dom-picker");
  window[key]?.();
  const controller = new AbortController();
  const options = { capture: true, signal: controller.signal };
  const box = document.createElement("div");
  box.style.cssText = "position:fixed;pointer-events:none;z-index:2147483647;background:#3b82f624;outline:2px solid #3b82f6;border-radius:3px";
  document.documentElement.append(box);
  const stop = () => {
    controller.abort();
    box.remove();
    delete window[key];
  };
  window[key] = stop;
  const selector = (element) => {
    const parts = [];
    for (let node = element; node; node = node.parentElement) {
      const id = "#" + CSS.escape(node.id);
      if (node.id && document.querySelectorAll(id).length === 1) {
        parts.unshift((node === element ? CSS.escape(node.localName) : "") + id);
        break;
      }
      if (!node.parentElement) {
        parts.unshift("html:root");
        break;
      }
      const tag = CSS.escape(node.localName);
      const siblings = Array.from(node.parentElement.children).filter(s => s.localName === node.localName);
      parts.unshift(siblings.length === 1 ? tag : tag + ":nth-of-type(" + (siblings.indexOf(node) + 1) + ")");
    }
    return parts.join(" > ");
  };
  window.addEventListener("mousemove", event => {
    if (!(event.target instanceof Element)) return;
    const { left, top, width, height } = event.target.getBoundingClientRect();
    Object.assign(box.style, { left:left+"px", top:top+"px", width:width+"px", height:height+"px" });
  }, options);
  window.addEventListener("click", event => {
    if (!(event.target instanceof Element)) return;
    event.preventDefault();
    event.stopImmediatePropagation();
    stop();
    report(selector(event.target));
  }, options);
  window.addEventListener("keydown", event => {
    if (event.key === "Escape") { stop(); report(""); }
  }, options);
}
