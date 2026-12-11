import { describe, expect, it } from "vitest";
import { toCsv } from "./csv";
import { bindingFromEvent, matchBinding, sameBinding } from "./keys";
import { addDaysIso, periodStart } from "./period";
import { openTab, setTabValue } from "./tabs";
import { foldText, matchesText } from "./text";
import { createViewStore, devicePref } from "./views";

describe("text", () => {
  it("folds Arabic letters, Persian digits and the half space", () => {
    expect(foldText("\u0643\u064a\u200c\u06f1\u06f2")).toBe("\u06a9\u06cc12");
    expect(matchesText("Gold ring 18K", "ring 18")).toBe(true);
    expect(matchesText("Gold ring", "chain")).toBe(false);
  });
});

describe("csv", () => {
  it("quotes cells and defuses formulas but keeps signed numbers", () => {
    expect(toCsv([["=1+1", "-12.5", 'a"b']])).toBe(`"'=1+1","-12.5","a""b"`);
  });
});

describe("keys", () => {
  it("needs every modifier to match", () => {
    const event = { code: "KeyS", ctrlKey: false, metaKey: true, altKey: false, shiftKey: false };
    expect(matchBinding(event, { code: "KeyS", mod: true, label: "Ctrl S" })).toBe(true);
    expect(matchBinding(event, { code: "KeyS", label: "S" })).toBe(false);
  });
});

describe("period", () => {
  const fa = { persian: true, weekStartsOn: 6 };
  const en = { persian: false, weekStartsOn: 1 };
  it("starts weeks, months and years in both calendars", () => {
    expect(addDaysIso("2026-12-31", 1)).toBe("2027-01-01");
    expect(periodStart("2026-12-10", "week", fa)).toBe("2026-12-05");
    expect(periodStart("2026-12-10", "week", en)).toBe("2026-12-07");
    expect(periodStart("2026-12-10", "month", fa)).toBe("2026-11-22");
    expect(periodStart("2026-12-10", "year", fa)).toBe("2026-03-21");
    expect(periodStart("2026-12-10", "month", en)).toBe("2026-12-01");
    expect(periodStart("2026-12-10", "year", en)).toBe("2026-01-01");
  });
});

describe("tabs", () => {
  it("drops only a clean tab when full", () => {
    let tabs = openTab(openTab([], "/a", "a", 2), "/b", "b", 2);
    tabs = setTabValue(tabs, "/a", "x", 1);
    tabs = openTab(tabs, "/c", "c", 2);
    expect(tabs.map((t) => t.path)).toEqual(["/a", "/c"]);
    tabs = setTabValue(tabs, "/c", "x", 1);
    expect(openTab(tabs, "/d", "d", 2)).toBe(tabs);
  });
});

describe("views", () => {
  it("keeps favourites, a capped recent list and saved views", () => {
    const store = createViewStore("kit.test", 2);
    store.toggleFavourite("a");
    for (const id of ["a", "b", "c"]) store.addRecent(id);
    store.toggleSaved({ report: "a", search: { from: "1", to: "2" } });
    store.toggleSaved({ report: "a", search: { to: "2", from: "1" } });
    expect(store.read()).toEqual({ favourites: ["a"], recent: ["c", "b"], saved: [] });
  });
});

describe("devicePref", () => {
  it("falls back when nothing readable is stored", () => {
    const pref = devicePref<string[]>("kit.test.pref");
    expect(pref.read(["a"])).toEqual(["a"]);
    pref.write(["b"]);
    expect(pref.read([])).toEqual(globalThis.localStorage ? ["b"] : []);
  });
});

describe("bindingFromEvent", () => {
  const ev = (code: string, o: Partial<Record<"ctrlKey" | "metaKey" | "altKey" | "shiftKey", boolean>> = {}) => ({
    code,
    ctrlKey: false,
    metaKey: false,
    altKey: false,
    shiftKey: false,
    ...o,
  });
  it("labels a press and ignores bare modifiers", () => {
    expect(bindingFromEvent(ev("KeyK", { ctrlKey: true }))).toEqual({ code: "KeyK", mod: true, label: "Ctrl K" });
    expect(bindingFromEvent(ev("F4"))).toEqual({ code: "F4", label: "F4" });
    expect(bindingFromEvent(ev("ShiftLeft", { shiftKey: true }))).toBeNull();
  });
  it("compares bindings by key and modifiers", () => {
    expect(sameBinding({ code: "F4", label: "F4" }, { code: "F4", label: "x" })).toBe(true);
    expect(sameBinding({ code: "KeyK", mod: true, label: "" }, { code: "KeyK", label: "" })).toBe(false);
  });
});
