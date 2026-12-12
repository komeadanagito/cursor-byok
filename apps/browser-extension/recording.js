//! Captures user clicks and form changes in a tab being recorded.

export function recordingScript(binding) {
  return `(${install})(${JSON.stringify(binding)})`;
}

function install(binding) {
  if (window !== window.top || window.__cursorDevToolsRecorders?.[binding]) return;
  const controller = new AbortController();
  const options = { capture: true, signal: controller.signal };
  (window.__cursorDevToolsRecorders ??= {})[binding] = controller;
  const elementSelector = element => {
    if (element.id) return `#${CSS.escape(element.id)}`;
    const pieces = [];
    while (element?.parentElement) {
      const index = [...element.parentElement.children].indexOf(element) + 1;
      pieces.unshift(`${element.tagName.toLowerCase()}:nth-child(${index})`);
      if (element.parentElement.id) return `#${CSS.escape(element.parentElement.id)} > ${pieces.join(' > ')}`;
      element = element.parentElement;
    }
    return `html > ${pieces.join(' > ')}`;
  };
  const publish = (event, change) => {
    if (!event.isTrusted || !(event.target instanceof Element) || typeof globalThis[binding] !== 'function') return;
    const target = event.target;
    const sensitive = /password|secret|token|passcode|card.?number|otp/i.test([target.type, target.name, target.autocomplete, target.id].join(' '));
    if (sensitive) return;
    if (change && !(target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement)) return;
    const result = change ? { action: 'input', text: target.value.slice(0, 2000) } : { action: 'click' };
    globalThis[binding](JSON.stringify({ ...result, selector: elementSelector(target) }));
  };
  addEventListener('click', event => publish(event, false), options);
  addEventListener('change', event => publish(event, true), options);
}
