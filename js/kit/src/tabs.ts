/**
 * Open-document tabs as pure operations; the app keeps the list in the store it
 * likes. Keep them in memory only when the values are sensitive.
 */
export interface DocTab {
  path: string;
  titleKey: string;
  label?: string;
  dirty: boolean;
  values: Record<string, unknown>;
}

const patch = (tabs: DocTab[], path: string, change: (tab: DocTab) => Partial<DocTab>): DocTab[] =>
  tabs.map((tab) => (tab.path === path ? { ...tab, ...change(tab) } : tab));

/**
 * Adds a clean tab unless one exists. When `max` tabs are open the oldest clean
 * one is dropped; when all are unsaved nothing changes (nothing is thrown away).
 */
export function openTab(tabs: DocTab[], path: string, titleKey: string, max: number): DocTab[] {
  if (tabs.some((tab) => tab.path === path)) return tabs;
  let next = tabs;
  if (next.length >= max) {
    const clean = next.find((tab) => !tab.dirty);
    if (!clean) return tabs;
    next = next.filter((tab) => tab !== clean);
  }
  return [...next, { path, titleKey, dirty: false, values: {} }];
}

export const setTabValue = (tabs: DocTab[], path: string, field: string, value: unknown): DocTab[] =>
  patch(tabs, path, (tab) => ({ dirty: true, values: { ...tab.values, [field]: value } }));

export const setTabLabel = (tabs: DocTab[], path: string, label: string): DocTab[] =>
  patch(tabs, path, () => ({ label }));

export const closeTab = (tabs: DocTab[], path: string): DocTab[] => tabs.filter((tab) => tab.path !== path);
