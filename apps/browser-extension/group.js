//! The blue Grok Build tab group: the tabs in it, and only those, are Grok Build's to use.

const GROUP = { title: 'Grok Build', color: 'blue' };
let grouping = Promise.resolve();

/** Recognised by how it looks, so it is the same group after Chrome restarts. */
const groups = () => chrome.tabGroups.query(GROUP);

export async function groupedTabs() {
  const ids = new Set((await groups()).map(group => group.id));
  return (await chrome.tabs.query({})).filter(tab => ids.has(tab.groupId));
}

/** Those of the user's own windows, whatever group they are in. */
export async function openTabs() {
  return (await chrome.tabs.query({ windowType: 'normal' })).filter(tab => !tab.incognito);
}

export function addToGroup(tabId) {
  const next = grouping.then(() => groupTab(tabId));
  grouping = next.catch(() => {});
  return next;
}

async function groupTab(tabId) {
  const { windowId, incognito } = await chrome.tabs.get(tabId);
  if (incognito) throw new Error('Private tabs cannot join the Grok Build group.');
  const group = (await groups()).find(group => group.windowId === windowId);
  if (group) {
    await chrome.tabs.group({ tabIds: [tabId], groupId: group.id });
    return;
  }
  const groupId = await chrome.tabs.group({ tabIds: [tabId], createProperties: { windowId } });
  await chrome.tabGroups.update(groupId, GROUP);
}

export async function newGroupedTab() {
  const [existing, open] = await Promise.all([groups(), chrome.windows.getAll({ windowTypes: ['normal'] })]);
  const windows = open.filter(window => !window.incognito);
  const group = existing.find(group => windows.some(window => window.id === group.windowId));
  const windowId = group?.windowId ?? (windows.find(window => window.focused) ?? windows[0])?.id;
  const tab = windowId === undefined ? (await chrome.windows.create({ url: 'about:blank' })).tabs[0]
    : await chrome.tabs.create({ windowId, url: 'about:blank', active: true });
  try {
    await addToGroup(tab.id);
    return tab.id;
  } catch (error) {
    try { await chrome.tabs.remove(tab.id); } catch {}
    throw error;
  }
}
