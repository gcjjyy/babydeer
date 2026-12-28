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
  }
  let {
    checked = $bindable(false),
    mixed = false,
    disabled,
    onchange,
    children,
    hint,
  }: Props = $props();

  const id = $props.id();
</script>

<label class={{ disabled }}>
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
    border-radius: 4px;
    background: var(--paper);
    cursor: default;
  }

  label:hover input:not(:checked, :disabled) {
    background: linear-gradient(var(--hover), var(--hover)) var(--paper);
  }

  input:is(:checked, :indeterminate) {
    border-color: var(--indigo);
    background: var(--indigo);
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

  @media (forced-colors: active) {
    input::before {
      background: CanvasText;
    }
  }
</style>
