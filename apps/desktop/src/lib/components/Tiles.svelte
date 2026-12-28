<!--
@component
Items side by side, e.g. as thumbnails. Like `List`, it stays quick with any number of
them and works with the same keys; Ctrl and the wheel, plus or minus change the size.
-->
<script lang="ts" generics="T">
  import { untrack, type Snippet } from "svelte";
  import { interaction, type Actions } from "$lib/list/interaction";
  import type { ListModel } from "$lib/list/model.svelte";
  import { scrollToRow, visibleRows } from "$lib/list/viewport";
  import { isModPressed } from "$lib/shortcuts";

  interface Props extends Actions<T> {
    label: string;
    list: ListModel<T>;
    /** Side of the square for the picture, in pixels. */
    size: number;
    /** One step larger or smaller, or 0 for the usual size. */
    onresize?: (step: 1 | 0 | -1) => void;
    /** What is above the name. */
    picture: Snippet<[item: T]>;
    name: Snippet<[item: T]>;
    /** Extra attributes for the tile of an item. */
    tileAttributes?: (item: T) => Record<string, string | boolean | undefined>;
    /** Shown instead of tiles if there are none. */
    empty?: Snippet;
    /** Other content or another order is on its way. */
    busy?: boolean;
    /** The element that has the keyboard focus. */
    element?: HTMLElement | undefined;
  }
  let {
    label,
    list,
    size,
    onresize,
    picture,
    name,
    nameOf,
    onopen,
    onmenu,
    ondrag,
    tileAttributes,
    empty,
    busy = false,
    element = $bindable(),
  }: Props = $props();

  const PADDING = 8;
  const NAME = 28;
  const MARGIN = 8;
  /** Pixels of the wheel that change the size by one step. */
  const NOTCH = 60;

  const id = $props.id();

  let scrollTop = $state(0);
  let height = $state(0);
  let width = $state(0);

  const line = $derived(size + 2 * PADDING + NAME);
  const across = $derived(Math.max(1, Math.floor((width - 2 * MARGIN) / (size + 2 * PADDING))));
  const lines = $derived(
    visibleRows(scrollTop, height - 2 * MARGIN, line, Math.ceil(list.length / across)),
  );
  const positions = $derived.by(() => {
    const first = lines.first * across;
    const count = Math.min(lines.count * across, list.length - first);
    return Array.from({ length: count }, (_, i) => first + i);
  });

  // The model knows where to begin, and the same tiles stay visible if their size or
  // the window changes. What is selected is worth going to.
  $effect(() => {
    void [list.arrival, across, line];
    untrack(() => {
      scrollTo((list.top / across) * line);
      if (list.count > 0) reveal(list.active);
    });
  });

  function reveal(position: number) {
    if (!element) return;
    const viewport = height - 2 * MARGIN;
    scrollTo(scrollToRow(Math.floor(position / across), element.scrollTop, viewport, line));
  }

  function scrollTo(top: number) {
    if (!element || element.scrollTop === top) return;
    element.scrollTop = top;
    // The tiles have to be there before the browser reports the scrolling.
    scrollTop = element.scrollTop;
  }

  const handlers = interaction(() => ({
    list,
    nameOf,
    across,
    lines: Math.floor((height - 2 * MARGIN) / line),
    reveal,
    onopen,
    onmenu,
    ondrag,
  }));

  /** Pixels of the wheel since the last step. */
  let turned = 0;

  function onwheel(event: WheelEvent) {
    if (!event.ctrlKey && !event.metaKey) return;
    // Otherwise the web view would enlarge the whole window.
    event.preventDefault();
    turned = Math.sign(turned) === Math.sign(event.deltaY) ? turned + event.deltaY : event.deltaY;
    if (Math.abs(turned) < NOTCH) return;
    onresize?.(turned < 0 ? 1 : -1);
    turned = 0;
  }

  function onkeydown(event: KeyboardEvent & { currentTarget: HTMLElement }) {
    // The plus of many keyboards needs Shift, and the key without it is meant as well.
    const steps: Record<string, 1 | 0 | -1> = { "+": 1, "=": 1, "-": -1, "0": 0 };
    const step = isModPressed(event) && !event.altKey ? steps[event.key] : undefined;
    if (step === undefined) return handlers.onkeydown(event);
    event.preventDefault();
    onresize?.(step);
  }
</script>

<!-- svelte-ignore a11y_click_events_have_key_events (all of it works with keys as well) -->
<div
  class="tiles"
  role="listbox"
  tabindex="0"
  aria-label={label}
  aria-multiselectable="true"
  aria-busy={busy}
  aria-activedescendant={list.active >= 0 ? `${id}-${list.active}` : undefined}
  style:--size="{size}px"
  style:--padding="{PADDING}px"
  style:--line="{line}px"
  style:padding="{MARGIN}px"
  bind:this={element}
  bind:clientHeight={height}
  bind:clientWidth={width}
  onscroll={(event) => {
    scrollTop = event.currentTarget.scrollTop;
    list.top = (scrollTop / line) * across;
  }}
  {...handlers}
  {onkeydown}
  {onwheel}
>
  {#if list.length === 0}
    <div role="option" aria-selected="false" aria-disabled="true">{@render empty?.()}</div>
  {:else}
    <div role="presentation" style:height="{Math.ceil(list.length / across) * line}px">
      <div
        class="visible"
        role="presentation"
        style:grid-template-columns="repeat({across}, minmax(0, 1fr))"
        style:translate="0 {lines.first * line}px"
      >
        {#each positions as position (position)}
          {const item = $derived(list.at(position))}
          {#if item !== undefined}
            <div
              role="option"
              id="{id}-{position}"
              class={["tile", { current: position === list.active }]}
              data-position={position}
              aria-setsize={list.length}
              aria-posinset={position + 1}
              aria-selected={list.isSelected(position)}
              {...tileAttributes?.(item)}
            >
              <div class="picture">{@render picture(item)}</div>
              <div class="name">{@render name(item)}</div>
            </div>
          {/if}
        {/each}
      </div>
    </div>
  {/if}
</div>

<style>
  .tiles {
    position: relative;
    flex: 1;
    min-width: 0;
    min-height: 0;
    background: var(--paper);
    overflow: hidden auto;
    outline: none;
  }

  .visible {
    display: grid;
    grid-auto-rows: var(--line);
  }

  .tile {
    contain: strict;
    padding: var(--padding);
    border-radius: var(--round);
  }

  .tile:hover {
    background: var(--hover);
  }

  .tile[aria-selected="true"] {
    background: var(--chosen);
  }

  /* Something dragged over the tile would land in this folder. */
  .tile[data-target="true"] {
    background: var(--chosen);
    outline: 2px solid var(--indigo);
    outline-offset: -2px;
  }

  .tiles:focus-visible .current {
    outline: 2px solid var(--indigo);
    outline-offset: -2px;
  }

  .picture {
    display: grid;
    height: var(--size);
    place-items: end center;
  }

  .name {
    display: flex;
    justify-content: center;
    align-items: center;
    height: 28px;
    margin-bottom: -4px;
  }

  /* Tiles that will be replaced fade, but only if it takes a while. */
  @media (prefers-reduced-motion: no-preference) {
    .tiles[aria-busy="true"] .visible {
      opacity: 0.5;
      transition: opacity var(--slow) 500ms;
    }
  }
</style>
