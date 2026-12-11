/** Favourite, recent and saved views (reports, lists) of this device, in localStorage. */
export interface SavedView {
  report: string;
  search: Record<string, string>;
}

export interface ViewPrefs {
  favourites: string[];
  recent: string[];
  saved: SavedView[];
}

export const EMPTY_VIEW_PREFS: ViewPrefs = { favourites: [], recent: [], saved: [] };

export function sameView(a: SavedView, b: SavedView): boolean {
  const key = (v: SavedView) => JSON.stringify([v.report, Object.entries(v.search).sort()]);
  return key(a) === key(b);
}

export function createViewStore(storageKey: string, recentMax = 8) {
  const listeners = new Set<() => void>();
  let cache: ViewPrefs | undefined;

  const read = (): ViewPrefs => {
    if (cache) return cache;
    try {
      const raw = globalThis.localStorage?.getItem(storageKey) ?? "{}";
      cache = { ...EMPTY_VIEW_PREFS, ...(JSON.parse(raw) as Partial<ViewPrefs>) };
    } catch {
      cache = EMPTY_VIEW_PREFS;
    }
    return cache;
  };

  const write = (next: ViewPrefs) => {
    cache = next;
    try {
      globalThis.localStorage?.setItem(storageKey, JSON.stringify(next));
    } catch {
      /* private mode: kept until reload */
    }
    for (const l of listeners) l();
  };

  return {
    read,
    subscribe(listener: () => void): () => void {
      listeners.add(listener);
      return () => void listeners.delete(listener);
    },
    toggleFavourite(id: string) {
      const p = read();
      const on = p.favourites.includes(id);
      write({ ...p, favourites: on ? p.favourites.filter((x) => x !== id) : [...p.favourites, id] });
    },
    addRecent(id: string) {
      const p = read();
      write({ ...p, recent: [id, ...p.recent.filter((x) => x !== id)].slice(0, recentMax) });
    },
    toggleSaved(view: SavedView) {
      const p = read();
      const rest = p.saved.filter((v) => !sameView(v, view));
      write({ ...p, saved: rest.length === p.saved.length ? [view, ...p.saved] : rest });
    },
  };
}

/** One remembered value of this device (column choice, form defaults) in localStorage. */
export function devicePref<T>(storageKey: string) {
  return {
    read(fallback: T): T {
      try {
        const raw = globalThis.localStorage?.getItem(storageKey);
        return raw ? (JSON.parse(raw) as T) : fallback;
      } catch {
        return fallback;
      }
    },
    write(value: T): void {
      try {
        globalThis.localStorage?.setItem(storageKey, JSON.stringify(value));
      } catch {
        /* private mode: not kept */
      }
    },
  };
}
