/** Keyboard shortcuts of all actions, as listed in docs/GUI.md. */
import type { Platform } from "./api/types";

/**
 * `mod` is ⌘ on macOS and Ctrl everywhere else. The first shortcut of an action
 * is the one shown in menus and tooltips.
 */
const SHORTCUTS = {
  open: ["mod+o"],
  create: ["mod+n"],
  extract: ["mod+e"],
  search: ["mod+f"],
  add: ["Insert", "mod+shift+a"],
  remove: ["Delete"],
  rename: ["F2"],
  test: ["mod+t"],
  copy: ["mod+c"],
  paste: ["mod+v"],
  preview: ["F7"],
  folders: ["F8"],
  parent: ["Backspace", "alt+ArrowUp"],
  settings: ["mod+,"],
  newWindow: ["mod+shift+n"],
  closeWindow: ["mod+w"],
};
export type Action = keyof typeof SHORTCUTS;

/** Macs have no Insert key, and what they call delete is Backspace. */
const ON_MAC: Partial<typeof SHORTCUTS> = {
  add: ["mod+shift+a", "Insert"],
  remove: ["mod+Backspace", "Delete"],
  parent: ["mod+ArrowUp", "Backspace", "alt+ArrowUp"],
};

let mac = false;

export function setPlatform(platform: Platform): void {
  mac = platform === "macos";
}

function shortcuts(action: Action): string[] {
  return (mac && ON_MAC[action]) || SHORTCUTS[action];
}

/** Whether a key press is a shortcut for the action. */
export function isAction(event: KeyboardEvent, action: Action): boolean {
  return shortcuts(action).some((shortcut) => isPressed(event, shortcut));
}

/** Whether the key that adds single items to a selection is held. */
export function isModPressed(event: MouseEvent | KeyboardEvent): boolean {
  return mac ? event.metaKey : event.ctrlKey;
}

export function isPressed(event: KeyboardEvent, shortcut: string): boolean {
  const { mod, alt, shift, key } = parse(shortcut);
  return (
    isModPressed(event) === mod &&
    !(mac ? event.ctrlKey : event.metaKey) &&
    event.altKey === alt &&
    event.shiftKey === shift &&
    isKey(event, key)
  );
}

function isKey(event: KeyboardEvent, key: string): boolean {
  if (event.key.toLowerCase() === key.toLowerCase()) return true;
  // With Hangul or Cyrillic switched on only the code tells which letter it is.
  const otherScript = event.key.length === 1 && event.key > "\u007f";
  return otherScript && event.code === `Key${key.toUpperCase()}`;
}

const NAMES: Record<string, [mac: string, other: string]> = {
  mod: ["⌘", "Ctrl"],
  shift: ["⇧", "Shift"],
  alt: ["⌥", "Alt"],
  Delete: ["⌦", "Delete"],
  Insert: ["Insert", "Insert"],
  Backspace: ["⌫", "Backspace"],
  ArrowUp: ["↑", "↑"],
};

/** How a shortcut is written: "Ctrl+Shift+A", or "⇧⌘A" on macOS. */
export function keysOf(action: Action): string {
  const { mod, alt, shift, key } = parse(shortcuts(action)[0]!);
  const name = (part: string) => NAMES[part]?.[mac ? 0 : 1] ?? part.toUpperCase();
  const modifiers = mac
    ? [alt && "alt", shift && "shift", mod && "mod"]
    : [mod && "mod", alt && "alt", shift && "shift"];
  return [...modifiers.filter((part) => part !== false), key].map(name).join(mac ? "" : "+");
}

function parse(shortcut: string) {
  const parts = shortcut.split("+");
  return {
    mod: parts.includes("mod"),
    alt: parts.includes("alt"),
    shift: parts.includes("shift"),
    key: parts.at(-1)!,
  };
}
