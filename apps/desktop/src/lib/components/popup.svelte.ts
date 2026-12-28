/** Menus and lists of options. One at a time; `Menu.svelte` draws it. */
import { on } from "svelte/events";
import type { GlyphName } from "./glyphs";
import type { Box } from "./place";
import { hideTip } from "./tips.svelte";

export interface MenuItem {
  label: string;
  action: () => void;
  icon?: GlyphName;
  /** Shortcut that does the same. */
  keys?: string;
  /** More about it, in smaller print below the label. */
  note?: string;
  disabled?: boolean;
  danger?: boolean;
  /** Set for items that are switched on and off, or chosen from a group. */
  checked?: boolean;
  /** The item is one of several that exclude each other. */
  radio?: boolean;
}

export type MenuEntry = MenuItem | { heading: string } | "line";

export interface Popup {
  entries: MenuEntry[];
  role: "menu" | "listbox";
  label: string;
  /** An element or a point in the window. */
  anchor: Box;
  align: "left" | "right";
  /** Opened with the keyboard: then an item is highlighted at once. */
  keyboard: boolean;
  /** Gets the focus back. */
  opener: HTMLElement | null;
}

let popup: Popup | null = $state.raw(null);

export function currentPopup(): Popup | null {
  return popup;
}

export function closePopup({ focus = true } = {}): void {
  const opener = popup?.opener;
  popup = null;
  if (focus) opener?.focus({ preventScroll: true });
}

function open(next: Popup): void {
  hideTip();
  popup = next.entries.length > 0 ? next : null;
}

/** Opens a menu at the pointer or, with the keyboard, below an element. */
export function showContextMenu(
  event: MouseEvent | KeyboardEvent,
  entries: MenuEntry[],
  { label, below }: { label: string; below?: Element | null | undefined },
): void {
  event.preventDefault();
  const opener = document.activeElement as HTMLElement | null;
  const keyboard = !(event instanceof MouseEvent) || event.button !== 2;
  const pointer =
    event instanceof MouseEvent ? { x: event.clientX, y: event.clientY } : { x: 0, y: 0 };
  let anchor: Box = { ...pointer, width: 0, height: 0 };
  if (keyboard && below) {
    const { x, y, height } = below.getBoundingClientRect();
    anchor = { x: x + 24, y, width: 0, height };
  }
  open({ entries, role: "menu", label, anchor, align: "left", keyboard, opener });
}

interface Options {
  role?: Popup["role"];
  /** Which edge of the button the menu is flush with, in reading direction. */
  align?: "start" | "end";
  /** What the menu is for, if the button does not say that itself. */
  label?: string;
}

/**
 * Makes a button open a menu: `{@attach menuButton(() => [...])}`. The entries
 * are only made when the menu opens.
 */
export function menuButton(
  entries: () => MenuEntry[],
  { role = "menu", align = "start", label }: Options = {},
) {
  return (element: HTMLElement) => {
    const toggle = (keyboard: boolean) => {
      if (popup?.opener === element) return closePopup();
      const rightToLeft = getComputedStyle(element).direction === "rtl";
      open({
        entries: entries(),
        role,
        label: label ?? element.getAttribute("aria-label") ?? element.textContent.trim(),
        anchor: element.getBoundingClientRect(),
        align: (align === "start") === rightToLeft ? "right" : "left",
        keyboard,
        opener: element,
      });
    };
    element.setAttribute("aria-haspopup", role);
    $effect(() => element.setAttribute("aria-expanded", String(popup?.opener === element)));
    const listeners = [
      on(element, "pointerdown", (event) => {
        if (event.button === 0) toggle(false);
      }),
      // The mouse has done its part already; this is for keyboards and screen readers.
      on(element, "click", (event) => {
        if (event.detail === 0) toggle(true);
      }),
      on(element, "keydown", (event) => {
        if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
        event.preventDefault();
        toggle(true);
      }),
    ];
    return () => {
      for (const remove of listeners) remove();
      if (popup?.opener === element) closePopup({ focus: false });
    };
  };
}
