//! Shows the connection, and moves the tab on screen into or out of the Grok Build group.

const element = id => document.querySelector(`#${id}`);
const status = element('status');
const types = ['share', 'unshare', 'take'];
const buttons = types.map(element);
let busy = false;

async function send(type) {
  if (busy) return;
  busy = true;
  for (const button of buttons) button.disabled = true;
  try {
    const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
    const tabId = tab?.incognito ? undefined : tab?.id;
    const reply = await chrome.runtime.sendMessage({ type, tabId });
    if (!reply) throw new Error('Grok BYOK 没有返回连接状态。');
    if ('connected' in reply) {
      element('share').hidden = tabId === undefined || !reply.connected || reply.shared;
      element('unshare').hidden = tabId === undefined || !reply.connected || !reply.shared;
      element('take').hidden = !reply.elsewhere;
    }
    status.textContent = reply.error ?? (reply.connected ? `已连接，Grok Build 组里有 ${reply.count} 个标签页` : '正在连接 Grok BYOK…');
  } catch (error) {
    status.textContent = error.message;
  } finally {
    busy = false;
    for (const button of buttons) button.disabled = false;
  }
}

buttons.forEach((button, index) => button.addEventListener('click', () => void send(types[index])));
void send('status');
