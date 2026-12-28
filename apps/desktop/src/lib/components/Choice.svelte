<!--
@component
One of a few possibilities that are all visible. The three layouts behave the
same: `segments` for a word or two, `tiles` with a short sentence each, and
`rows` for the large answers of the setup.
-->
<script lang="ts" generics="T extends string | number | null">
  import type { Snippet } from "svelte";

  interface Option {
    value: T;
    label: string;
    /** One plain sentence about it. */
    note?: string;
  }
  interface Props {
    /** What is being chosen, for screen readers and, if `showLabel`, for all. */
    label: string;
    showLabel?: boolean;
    options: readonly Option[];
    value: T;
    onchange?: (value: T) => void;
    /** An option was clicked, even if it had been chosen before. */
    onpick?: (value: T) => void;
    layout?: "segments" | "tiles" | "rows";
    disabled?: boolean;
    /** After the options, e.g. a tile with a menu of rarer ones. */
    children?: Snippet;
  }
  let {
    label,
    showLabel = false,
    options,
    value = $bindable(),
    onchange,
    onpick,
    layout = "segments",
    disabled = false,
    children,
  }: Props = $props();

  const name = $props.id();
</script>

<fieldset {disabled}>
  <legend class={{ "visually-hidden": !showLabel }}>{label}</legend>
  <div class={layout}>
    {#each options as option (option.value)}
      <!-- The label passes every click on to its input, which is no second one. -->
      <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions (a shortcut for the pointer) -->
      <label
        class={{ chosen: option.value === value }}
        onclick={onpick &&
          ((event) => {
            if (!(event.target instanceof HTMLInputElement)) onpick(option.value);
          })}
      >
        <input
          class="visually-hidden"
          type="radio"
          {name}
          value={option.value}
          checked={option.value === value}
          onchange={() => {
            value = option.value;
            onchange?.(option.value);
          }}
        />
        {#if layout === "rows"}<span class="dot"></span>{/if}
        <span class="text">
          <span class="name">{option.label}</span>
          {#if option.note}<small>{option.note}</small>{/if}
        </span>
      </label>
    {/each}
    {@render children?.()}
  </div>
</fieldset>

<style>
  fieldset {
    min-width: 0;
    padding: 0;
    border: 0;
  }

  legend {
    margin-bottom: 4px;
    padding: 0;
    font-weight: 500;
  }

  label {
    position: relative;
    display: flex;
    align-items: center;
    background: var(--paper);
    transition: background-color var(--quick);
  }

  label:hover {
    background: linear-gradient(var(--hover), var(--hover)) var(--paper);
  }

  label:has(:focus-visible) {
    z-index: 1;
    outline: 2px solid var(--forest);
    outline-offset: 2px;
  }

  .name {
    font-weight: 500;
  }

  small {
    display: block;
    font: var(--small);
    color: var(--ink-soft);
  }

  fieldset:disabled {
    opacity: 0.6;
  }

  .segments {
    display: inline-flex;
    max-width: 100%;
    padding: 2px;
    border-radius: var(--round);
    background: var(--fill);
  }

  .segments label {
    min-width: 0;
    height: calc(var(--row) - 4px);
    padding-inline: 12px;
    border-radius: 8px;
    background: none;
    color: var(--ink-soft);
    white-space: nowrap;
  }

  .segments label:hover {
    color: var(--ink);
  }

  .segments .chosen,
  .segments .chosen:hover {
    background: var(--thumb);
    color: var(--ink);
  }

  .segments .chosen .name {
    font-weight: 650;
  }

  .tiles {
    display: grid;
    grid-template-columns: repeat(var(--columns, 3), minmax(0, 1fr));
    gap: 8px;
  }

  .tiles label {
    min-width: 0;
    min-height: 52px;
    padding: 6px 9px;
    border-radius: 12px;
  }

  .rows {
    display: grid;
    gap: 8px;
  }

  .rows label {
    gap: 12px;
    min-height: 56px;
    padding: 8px 16px;
    border-radius: 14px;
    background: var(--mist);
  }

  .rows label:hover {
    background: linear-gradient(var(--hover), var(--hover)) var(--mist);
  }

  :is(.tiles, .rows) .chosen,
  :is(.tiles, .rows) .chosen:hover {
    background: var(--chosen);
    box-shadow: inset 0 0 0 2px var(--forest);
  }

  .dot {
    flex: none;
    width: 16px;
    height: 16px;
    border: 1px solid var(--edge);
    border-radius: 50%;
    background: var(--paper);
  }

  .chosen .dot {
    border: 5px solid var(--forest);
  }
</style>
