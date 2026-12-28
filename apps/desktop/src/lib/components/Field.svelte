<!--
@component
A text field with a label above it. `hint` explains it, `error` says what is
wrong and replaces the hint. Anything in `end` sits inside the field.
-->
<script lang="ts">
  import type { Snippet } from "svelte";
  import type { HTMLInputAttributes } from "svelte/elements";

  interface Props extends HTMLInputAttributes {
    label: string;
    value?: string;
    /** Only for screen readers, if something else shows what the field is for. */
    hideLabel?: boolean;
    hint?: string;
    error?: string | null;
    end?: Snippet;
    input?: HTMLInputElement;
  }
  let {
    label,
    value = $bindable(""),
    hideLabel = false,
    hint,
    error,
    end,
    input = $bindable(),
    ...rest
  }: Props = $props();

  const id = $props.id();
</script>

<div class="field">
  <label for={id} class={{ "visually-hidden": hideLabel }}>{label}</label>
  <div class={["box", { wrong: error }]}>
    <input
      type="text"
      autocomplete="off"
      spellcheck="false"
      {...rest}
      {id}
      bind:value
      bind:this={input}
      aria-invalid={error ? true : undefined}
      aria-describedby={error || hint ? `${id}-hint` : undefined}
    />
    {@render end?.()}
  </div>
  {#if error || hint}
    <p id="{id}-hint" class={{ error }} role={error ? "alert" : undefined}>{error || hint}</p>
  {/if}
</div>

<style>
  .field {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: 4px;
    min-width: 0;
  }

  label {
    font-weight: 500;
  }

  .box {
    display: flex;
    align-items: center;
    height: var(--row);
    border: 1px solid var(--edge);
    border-radius: var(--round);
    background: var(--paper);
  }

  .box:focus-within {
    border-color: var(--indigo);
    box-shadow: 0 0 0 1px var(--indigo);
  }

  .wrong,
  .wrong:focus-within {
    border-color: var(--safflower);
    box-shadow: 0 0 0 1px var(--safflower);
  }

  input {
    flex: 1;
    min-width: 0;
    height: 100%;
    padding-inline: 10px;
    border: 0;
    border-radius: inherit;
    background: none;
    outline: none;
  }

  p {
    font: var(--small);
    color: var(--ink-soft);
  }

  p.error {
    color: var(--safflower);
  }
</style>
