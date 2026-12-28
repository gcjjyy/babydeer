/** Tooltips. One at a time; `Tooltip.svelte` draws it. */
import { on } from "svelte/events";

export interface Tip {
  text: string;
  keys: string | undefined;
  anchor: Element;
  /** Says something new, which screen readers have to be told. */
  spoken?: boolean;
}

/** Milliseconds the pointer has to rest before a tooltip appears. */
const REST = 500;
/** After one was visible, the next ones appear at once for this long. */
const WARM = 300;

let tip: Tip | null = $state.raw(null);
let timer: ReturnType<typeof setTimeout> | undefined;
let hiddenAt = -Infinity;

export function currentTip(): Tip | null {
  return tip;
}

/** Shows a tooltip without waiting for the pointer, e.g. what is wrong with an input. */
export function showTip(text: string, anchor: Element): void {
  clearTimeout(timer);
  tip = { text, keys: undefined, anchor };
}

/** Says that something is done, e.g. "Copied", and disappears again. */
export function confirmAt(text: string, anchor: Element): void {
  clearTimeout(timer);
  tip = { text, keys: undefined, anchor, spoken: true };
  timer = setTimeout(hideTip, 1500);
}

export function hideTip(): void {
  clearTimeout(timer);
  if (tip) hiddenAt = performance.now();
  tip = null;
}

/**
 * Explains an element when the pointer rests on it or the keyboard reaches it:
 * `{@attach tooltip(() => archive.path)}`. No tooltip appears if the function
 * returns null, e.g. because the text next to it is not cut off.
 */
export function tooltip(text: (element: HTMLElement) => string | null, keys?: string) {
  return (element: HTMLElement) => {
    const show = () => {
      const value = text(element);
      tip = value ? { text: value, keys, anchor: element } : null;
    };
    const wait = () => {
      clearTimeout(timer);
      const warm = performance.now() - hiddenAt < WARM;
      timer = setTimeout(show, warm ? 0 : REST);
    };
    const listeners = [
      on(element, "pointerenter", (event) => {
        if (event.pointerType === "mouse") wait();
      }),
      on(element, "pointerleave", hideTip),
      on(element, "pointerdown", hideTip),
      on(element, "focus", () => {
        if (element.matches(":focus-visible")) wait();
      }),
      on(element, "blur", hideTip),
      on(element, "keydown", hideTip),
    ];
    return () => {
      for (const remove of listeners) remove();
      if (tip?.anchor === element) hideTip();
    };
  };
}

/** For texts that are cut off when there is no room: shows all of them. */
export function ifCutOff(element: HTMLElement): string | null {
  const parts = [element, ...element.querySelectorAll<HTMLElement>(":not(.visually-hidden)")];
  const cut = parts.some((part) => part.scrollWidth > part.clientWidth && part.clientWidth > 0);
  return cut ? element.textContent : null;
}
