<!--
@component
A list with columns that stays quick with hundreds of thousands of rows, because
only the visible ones exist. Selection works as in a file manager; the state is
in a `ListModel`, which the owner fills.
-->
<script lang="ts" module>
  import type { Snippet } from "svelte";
  import type { Measured } from "$lib/list/columns";

  export interface Column<T> extends Measured {
    id: string;
    label: string;
    /** Text of the cell, or `cell` for anything else, which also gets the id. */
    text?: (item: T) => string;
    cell?: Snippet<[item: T, id: string]>;
    /** Numbers are aligned at the right, where their last digit is in all languages. */
    number?: boolean;
  }
</script>

<script lang="ts" generics="T">
  import Glyph from "./Glyph.svelte";
  import { untrack } from "svelte";
  import { fitColumns, GAP } from "$lib/list/columns";
  import { interaction, type Actions } from "$lib/list/interaction";
  import type { ListModel } from "$lib/list/model.svelte";
  import { scrollToRow, visibleRows } from "$lib/list/viewport";
  import { isPressed } from "$lib/shortcuts";

  interface Props extends Actions<T> {
    label: string;
    list: ListModel<T>;
    columns: Column<T>[];
    sort?: { column: string; descending: boolean };
    onsort?: (column: string) => void;
    onheadermenu?: (event: MouseEvent | KeyboardEvent, below: Element | null) => void;
    /** Extra attributes for the row of an item. */
    rowAttributes?: (item: T) => Record<string, string | boolean | undefined>;
    /** Shown instead of rows if there are none. */
    empty?: Snippet;
    /** Other content or another order is on its way. */
    busy?: boolean;
    /** The element that has the keyboard focus. */
    element?: HTMLElement | undefined;
  }
  let {
    label,
    list,
    columns,
    nameOf,
    sort,
    onsort,
    onopen,
    onmenu,
    onheadermenu,
    ondrag,
    rowAttributes,
    empty,
    busy = false,
    element = $bindable(),
  }: Props = $props();

  const ROW = 32;
  const HEADER = 28;
  const MARGIN = 16;

  const id = $props.id();

  let scrollTop = $state(0);
  let height = $state(0);
  let width = $state(0);

  const shown = $derived(fitColumns(columns, width - 2 * MARGIN));
  const template = $derived(
    shown.map(({ width }, i) => (i === 0 ? "minmax(0, 1fr)" : `${width}px`)).join(" "),
  );
  const rows = $derived(visibleRows(scrollTop, height - HEADER, ROW, list.length));
  const positions = $derived(Array.from({ length: rows.count }, (_, i) => rows.first + i));

  // The model knows where to begin; what is selected is worth going to.
  $effect(() => {
    void list.arrival;
    untrack(() => {
      scrollTo(list.top * ROW);
      if (list.count > 0) reveal(list.active, true);
    });
  });

  /** Makes a row visible; with `center`, it does not end up at the very edge. */
  function reveal(position: number, center = false) {
    if (!element) return;
    const viewport = height - HEADER;
    const nearest = scrollToRow(position, element.scrollTop, viewport, ROW);
    if (nearest === element.scrollTop) return;
    scrollTo(center ? position * ROW - (viewport - ROW) / 2 : nearest);
  }

  function scrollTo(top: number) {
    if (!element) return;
    element.scrollTop = top;
    // The rows have to be there before the browser reports the scrolling.
    scrollTop = element.scrollTop;
  }

  const handlers = interaction(() => ({
    list,
    nameOf,
    across: 1,
    lines: Math.floor((height - HEADER) / ROW),
    reveal,
    onopen,
    onmenu,
    ondrag,
  }));

  const inHeader = (event: Event) => (event.target as Element).closest(".header") !== null;

  function onHeaderKey(event: KeyboardEvent & { currentTarget: HTMLButtonElement }) {
    const button = event.currentTarget;
    if (event.key === "ContextMenu" || isPressed(event, "shift+F10")) {
      return onheadermenu?.(event, button);
    }
    const forward = getComputedStyle(button).direction === "rtl" ? -1 : 1;
    const step = { ArrowRight: forward, ArrowLeft: -forward }[event.key];
    if (!step) return;
    const buttons = [...button.closest(".header")!.querySelectorAll("button")];
    buttons[buttons.indexOf(button) + step]?.focus();
  }
</script>

<!-- svelte-ignore a11y_click_events_have_key_events (all of it works with keys as well) -->
<div
  class="list"
  role="grid"
  tabindex="0"
  aria-label={label}
  aria-multiselectable="true"
  aria-rowcount={list.length + 1}
  aria-busy={busy}
  aria-activedescendant={list.active >= 0 ? `${id}-${list.active}` : undefined}
  style:--column-gap="{GAP}px"
  bind:this={element}
  bind:clientHeight={height}
  bind:clientWidth={width}
  onscroll={(event) => {
    scrollTop = event.currentTarget.scrollTop;
    list.top = scrollTop / ROW;
  }}
  {...handlers}
  onpointerdown={(event) => {
    if (!inHeader(event)) handlers.onpointerdown(event);
  }}
  oncontextmenu={(event) => {
    if (inHeader(event)) onheadermenu?.(event, null);
    else handlers.oncontextmenu(event);
  }}
>
  <div class="header" role="row" aria-rowindex={1} style:grid-template-columns={template}>
    {#each shown as column (column.id)}
      {const sorted = $derived(sort?.column === column.id)}
      <div
        role="columnheader"
        aria-sort={sorted ? (sort?.descending ? "descending" : "ascending") : "none"}
      >
        <button
          type="button"
          class={{ sorted, number: column.number }}
          tabindex={column === (shown.find((c) => c.id === sort?.column) ?? shown[0]) ? 0 : -1}
          onclick={(event) => {
            onsort?.(column.id);
            // Whoever used the mouse goes on in the list, as in any file manager.
            if (event.detail > 0) element?.focus({ preventScroll: true });
          }}
          onkeydown={onHeaderKey}
        >
          <span>{column.label}</span>
          {#if sorted}
            {#if sort?.descending}<Glyph name="chevronDown" size={14} />{:else}<Glyph
                name="chevronUp"
                size={14}
              />{/if}
          {/if}
        </button>
      </div>
    {/each}
  </div>

  {#if list.length === 0}
    <!-- A grid may contain nothing but rows. -->
    <div role="row"><div role="gridcell">{@render empty?.()}</div></div>
  {:else}
    <div class="rows" role="presentation" style:height="{list.length * ROW}px">
      <div class="visible" role="presentation" style:translate="0 {rows.first * ROW}px">
        <!-- Rows that leave at one end come back at the other: new ones cost far more. -->
        {#each positions as position (position % rows.count)}
          {const item = $derived(list.at(position))}
          {#if item !== undefined}
            <div
              role="row"
              id="{id}-{position}"
              class={["row", { current: position === list.active }]}
              data-position={position}
              aria-rowindex={position + 2}
              aria-selected={list.isSelected(position)}
              style:grid-template-columns={template}
              {...rowAttributes?.(item)}
            >
              {#each shown as column (column.id)}
                <div role="gridcell" class={["cell", { number: column.number }]}>
                  {#if column.cell}{@render column.cell(item, column.id)}{:else}{column.text?.(
                      item,
                    )}{/if}
                </div>
              {/each}
            </div>
          {/if}
        {/each}
      </div>
    </div>
  {/if}
</div>

<style>
  .list {
    position: relative;
    flex: 1;
    min-width: 0;
    min-height: 0;
    background: var(--paper);
    overflow: hidden auto;
    outline: none;
  }

  .header,
  .row {
    display: grid;
    column-gap: var(--column-gap);
    padding-inline: var(--margin);
  }

  .header {
    position: sticky;
    z-index: 1;
    top: 0;
    height: 28px;
    background: var(--paper);
    font: var(--small);
    color: var(--ink-soft);
  }

  [role="columnheader"] {
    min-width: 0;
    margin-inline: -8px;
  }

  .header button {
    display: flex;
    align-items: center;
    gap: 2px;
    width: 100%;
    height: 100%;
    padding-inline: 8px;
    border-radius: var(--round-small);
  }

  .header button:hover {
    color: var(--ink);
  }

  .header button:focus-visible {
    outline-offset: -2px;
  }

  .sorted {
    color: var(--ink);
    font-weight: 600;
  }

  .header .number:dir(ltr) {
    flex-direction: row-reverse;
  }

  .header span {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .row {
    margin-inline: 8px;
    padding-inline: calc(var(--margin) - 8px);
    border-radius: var(--round);
  }

  .rows {
    contain: strict;
  }

  /* Rows that will be replaced fade, but only if it takes a while. */
  @media (prefers-reduced-motion: no-preference) {
    .list[aria-busy="true"] .rows {
      opacity: 0.5;
      transition: opacity var(--slow) 500ms;
    }
  }

  .row {
    contain: strict;
    height: 32px;
    align-items: center;
  }

  .row:hover {
    background: var(--hover);
  }

  .row[aria-selected="true"] {
    background: var(--chosen);
  }

  /* Something dragged over the row would land in this folder. */
  .row[data-target="true"] {
    background: var(--chosen);
    outline: 2px solid var(--forest);
    outline-offset: -2px;
  }

  .list:focus-visible .current {
    outline: 2px solid var(--forest);
    outline-offset: -2px;
  }

  .cell {
    min-width: 0;
    overflow: hidden;
    color: var(--ink-soft);
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .cell:first-child {
    color: var(--ink);
  }

  .number {
    text-align: right;
    font-variant-numeric: tabular-nums;
  }

  @media (forced-colors: active) {
    .row[aria-selected="true"] {
      background: Highlight;
      color: HighlightText;
      forced-color-adjust: none;
    }

    .row[aria-selected="true"] .cell {
      color: inherit;
    }
  }
</style>
