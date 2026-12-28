/**
 * Selecting, opening and dragging the items of a `ListModel` with keyboard, mouse and
 * finger, as in a file manager. Whoever draws the items gives each of them its position
 * in `data-position`.
 */
import { isModPressed, isPressed } from "$lib/shortcuts";
import type { ListModel } from "./model.svelte";
import { matches, typedLetter, Typeahead } from "./typeahead";
import { stepTo } from "./viewport";

export interface Actions<T> {
  /** What typed letters are compared with. */
  nameOf: (item: T) => string;
  onopen?: (item: T) => void;
  /**
   * A menu is asked for: for the selection if `below` is the item it belongs to, else for
   * all. With the keyboard, there is no pointer to open it at.
   */
  onmenu?: (event: MouseEvent | KeyboardEvent, below: Element | null) => void;
  /** The selected items are being dragged away. */
  ondrag?: () => void;
}

interface View<T> extends Actions<T> {
  list: ListModel<T>;
  /** Items next to each other. */
  across: number;
  /** Lines that are visible at once. */
  lines: number;
  /** Scrolls until the item is visible. */
  reveal: (position: number) => void;
}

type On<E extends Event> = E & { currentTarget: HTMLElement };

/** Pixels the pointer moves before pressing becomes dragging. */
const DRAG = 5;

/** Event handlers for the element that scrolls and has the keyboard focus. */
export function interaction<T>(view: () => View<T>) {
  const typeahead = new Typeahead();
  let pressed: { position: number; x: number; y: number; wasSelected: boolean } | null = null;

  function onkeydown(event: On<KeyboardEvent>): void {
    if (event.target !== event.currentTarget || event.defaultPrevented) return;
    const { list, across, lines, reveal, onopen } = view();
    if (list.length === 0) return;
    const rtl = getComputedStyle(event.currentTarget).direction === "rtl";
    const target = stepTo(event.key, list.active, { length: list.length, across, lines, rtl });
    const mod = isModPressed(event);

    if (target !== null && !event.altKey) {
      if (event.shiftKey) list.extend(target, mod);
      else if (mod) list.goTo(target);
      else list.select(target);
      reveal(target);
    } else if (isPressed(event, "mod+a")) {
      list.selectAll();
    } else if (event.key === " " && !typeahead.active) {
      if (list.active >= 0) list.toggle(list.active);
    } else if (event.key === "Enter") {
      const item = list.at(list.active);
      if (item && !event.repeat) onopen?.(item);
    } else if (event.key === "ContextMenu" || isPressed(event, "shift+F10")) {
      showMenu(event);
    } else {
      const letter = typedLetter(event);
      if (!letter) return;
      jump(letter);
    }
    event.preventDefault();
  }

  function jump(letter: string): void {
    const { list, nameOf, reveal } = view();
    const { typed, skipCurrent } = typeahead.type(letter);
    const start = Math.max(0, list.active) + (skipCurrent && list.active >= 0 ? 1 : 0);
    const found = list.find((item) => matches(nameOf(item), typed), start);
    if (found < 0) return;
    list.select(found);
    reveal(found);
  }

  function showMenu(event: On<KeyboardEvent>): void {
    const { list, reveal, onmenu } = view();
    if (list.active >= 0) {
      if (!list.isSelected(list.active)) list.select(list.active);
      reveal(list.active);
    }
    onmenu?.(event, itemAt(event.currentTarget, list.active));
  }

  function press(event: PointerEvent, position: number): void {
    const { list } = view();
    const mod = isModPressed(event);
    const wasSelected = list.isSelected(position);
    if (event.shiftKey) list.extend(position, mod);
    else if (mod) list.toggle(position);
    // Pressing on a selection may be the beginning of dragging all of it.
    else if (wasSelected) list.goTo(position);
    else list.select(position);
    const { clientX: x, clientY: y } = event;
    if (!event.shiftKey && !mod) pressed = { position, x, y, wasSelected };
  }

  function onpointerdown(event: On<PointerEvent>): void {
    if ((event.target as Element).closest("input")) return;
    // Touching is scrolling until the finger is lifted; see `onclick`.
    if (event.pointerType === "touch") return;
    const { list } = view();
    const position = positionOf(event);
    if (position < 0) {
      const onScrollBar = event.offsetX >= event.currentTarget.clientWidth;
      if (!onScrollBar) list.clear();
    } else if (event.button === 0) {
      press(event, position);
    } else if (event.button === 2 && !list.isSelected(position)) {
      list.select(position);
    }
  }

  function onpointermove(event: PointerEvent): void {
    if (!pressed || event.buttons !== 1) return;
    if (Math.hypot(event.clientX - pressed.x, event.clientY - pressed.y) < DRAG) return;
    pressed = null;
    view().ondrag?.();
  }

  function onclick(event: MouseEvent): void {
    const { list } = view();
    const position = positionOf(event);
    const touched = event instanceof PointerEvent && event.pointerType === "touch";
    if (touched && position >= 0) list.select(position);
    else if (pressed?.wasSelected && pressed.position === position) list.select(position);
    pressed = null;
  }

  function ondblclick(event: MouseEvent): void {
    const { list, onopen } = view();
    const item = list.at(positionOf(event));
    if (item && !isModPressed(event) && !event.shiftKey) onopen?.(item);
  }

  function oncontextmenu(event: On<MouseEvent>): void {
    view().onmenu?.(event, itemAt(event.currentTarget, positionOf(event)));
  }

  return {
    onkeydown,
    onpointerdown,
    onpointermove,
    onclick,
    ondblclick,
    oncontextmenu,
  };
}

function positionOf(event: Event): number {
  const item = (event.target as Element).closest<HTMLElement>("[data-position]");
  return item ? Number(item.dataset["position"]) : -1;
}

function itemAt(element: HTMLElement, position: number): Element | null {
  return element.querySelector(`[data-position="${position}"]`);
}
