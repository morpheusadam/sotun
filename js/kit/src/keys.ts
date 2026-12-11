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

const MODIFIER_CODES = new Set(["ControlLeft", "ControlRight", "AltLeft", "AltRight", "ShiftLeft", "ShiftRight", "MetaLeft", "MetaRight"]);

function codeLabel(code: string): string {
  if (code.startsWith("Key")) return code.slice(3);
  if (code.startsWith("Digit")) return code.slice(5);
  return code === "Slash" ? "/" : code;
}

/** Builds a binding from a key press, for "press the new shortcut" screens. A bare modifier gives null. */
export function bindingFromEvent(event: KeyEventLike): KeyBinding | null {
  if (MODIFIER_CODES.has(event.code)) return null;
  const mod = event.ctrlKey || event.metaKey;
  const parts = [mod ? "Ctrl" : "", event.altKey ? "Alt" : "", event.shiftKey ? "Shift" : "", codeLabel(event.code)];
  const binding: KeyBinding = { code: event.code, label: parts.filter(Boolean).join(" ") };
  if (mod) binding.mod = true;
  if (event.altKey) binding.alt = true;
  if (event.shiftKey) binding.shift = true;
  return binding;
}

/** True when two bindings fire on the same key press. */
export function sameBinding(a: KeyBinding, b: KeyBinding): boolean {
  return a.code === b.code && Boolean(a.mod) === Boolean(b.mod) && Boolean(a.alt) === Boolean(b.alt) && Boolean(a.shift) === Boolean(b.shift);
}
