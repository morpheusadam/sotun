/**
 * Keyboard bindings. Keys are matched by physical `code`, so they work with any
 * keyboard layout (Persian, Kurdish, Latin). Each app keeps its own key map.
 */
export interface KeyBinding {
  code: string;
  mod?: boolean;
  alt?: boolean;
  shift?: boolean;
  /** Printed on buttons and in the shortcut sheet. */
  label: string;
}

export type KeyEventLike = Pick<KeyboardEvent, "code" | "ctrlKey" | "metaKey" | "altKey" | "shiftKey">;

/** `mod` is Ctrl or Cmd. Every modifier must match exactly. */
export function matchBinding(event: KeyEventLike, key: KeyBinding): boolean {
  return (
    event.code === key.code &&
    (event.ctrlKey || event.metaKey) === Boolean(key.mod) &&
    event.altKey === Boolean(key.alt) &&
    event.shiftKey === Boolean(key.shift)
  );
}

/** True while the user types, so single-character shortcuts must stay quiet. */
export function isTypingTarget(target: EventTarget | null): boolean {
  if (typeof HTMLElement === "undefined" || !(target instanceof HTMLElement)) return false;
  return target.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(target.tagName);
}
