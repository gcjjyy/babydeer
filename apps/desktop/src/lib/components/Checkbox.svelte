<!--
@component
A checkbox with its label.
-->
<script lang="ts">
  import type { Snippet } from "svelte";

  interface Props {
    checked?: boolean;
    /** It stands for several, of which only some are checked. */
    mixed?: boolean;
    disabled?: boolean;
    onchange?: (checked: boolean) => void;
    /** The label. */
    children: Snippet;
    hint?: string;
    /** A switch for what is on or off; in settings it is at the end of the line. */
    look?: "box" | "switch" | "setting";
  }
  let {
    checked = $bindable(false),
    mixed = false,
    disabled,
    onchange,
    children,
    hint,
    look = "box",
  }: Props = $props();

  const id = $props.id();
</script>

<label class={[look, { disabled }]}>
  <input
    type="checkbox"
    bind:checked
    indeterminate={mixed}
    {disabled}
    onchange={() => onchange?.(checked)}
    aria-labelledby="{id}-label"
    aria-describedby={hint ? `${id}-hint` : undefined}
  />
  <span>
    <span id="{id}-label">{@render children()}</span>
    {#if hint}<small id="{id}-hint">{hint}</small>{/if}
  </span>
</label>

<style>
  label {
    display: inline-flex;
    gap: 8px;
    min-width: 0;
  }

  .disabled {
    color: var(--ink-soft);
    opacity: 0.6;
  }

  small {
    display: block;
    font: var(--small);
    color: var(--ink-soft);
  }

  input {
    flex: none;
    appearance: none;
    width: 16px;
    height: 16px;
    margin: 2px 0;
    border: 1px solid var(--edge);
    border-radius: 5px;
    background: var(--paper);
    cursor: default;
  }

  label:hover input:not(:checked, :disabled) {
    background: linear-gradient(var(--hover), var(--hover)) var(--paper);
  }

  input:is(:checked, :indeterminate) {
    border-color: var(--forest);
    background: var(--forest);
  }

  /* The tick, cut out of the colour of the text on indigo. */
  input:checked::before {
    content: "";
    display: block;
    height: 100%;
    background: var(--paper);
    clip-path: polygon(20% 48%, 29% 39%, 43% 53%, 72% 24%, 81% 33%, 43% 71%);
  }

  input:indeterminate::before {
    content: "";
    display: block;
    height: 100%;
    background: var(--paper);
    clip-path: inset(43% 22%);
  }

  :is(.switch, .setting) input {
    position: relative;
    width: 34px;
    height: 20px;
    margin: 0;
    border: 0;
    border-radius: 10px;
    background: var(--edge);
    transition: background-color var(--quick);
  }

  :is(.switch, .setting):hover input:not(:checked, :disabled) {
    background: linear-gradient(var(--hover), var(--hover)) var(--edge);
  }

  :is(.switch, .setting) input:checked {
    background: var(--forest);
  }

  :is(.switch, .setting) input::before {
    content: "";
    position: absolute;
    inset-block-start: 3px;
    inset-inline-start: 3px;
    width: 14px;
    height: 14px;
    border-radius: 50%;
    background: var(--paper);
    clip-path: none;
    transition: inset-inline-start var(--quick);
  }

  :is(.switch, .setting) input:checked::before {
    inset-inline-start: 17px;
  }

  .setting {
    display: flex;
    flex-direction: row-reverse;
    align-items: center;
    justify-content: space-between;
    gap: 24px;
  }

  .setting > span {
    font-weight: 500;
  }

  @media (forced-colors: active) {
    :is(.switch, .setting) input {
      outline: 1px solid CanvasText;
    }

    input::before {
      background: CanvasText;
    }
  }
</style>
