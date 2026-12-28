<!--
@component
A search field. Escape empties it; `onkeydown` receives all other keys.
-->
<script lang="ts">
  import Glyph from "./Glyph.svelte";
  import { t } from "$lib/i18n/index.svelte";

  interface Props {
    label: string;
    value: string;
    oninput: (value: string) => void;
    onkeydown?: (event: KeyboardEvent) => void;
    /** Shortcut shown while the field is empty. */
    keys?: string;
    input?: HTMLInputElement;
  }
  let { label, value, oninput, onkeydown, keys, input = $bindable() }: Props = $props();
</script>

<div class="search">
  <Glyph name="search" />
  <input
    type="text"
    role="searchbox"
    aria-label={label}
    placeholder={label}
    autocomplete="off"
    spellcheck="false"
    {value}
    bind:this={input}
    oninput={(event) => oninput(event.currentTarget.value)}
    onkeydown={(event) => {
      // Enter and the arrows belong to the input method while it is composing.
      if (event.isComposing) return;
      if (event.key === "Escape" && value) {
        event.stopPropagation();
        oninput("");
      } else {
        onkeydown?.(event);
      }
    }}
  />
  {#if value}
    <button
      type="button"
      aria-label={t("common.clear")}
      onclick={() => {
        oninput("");
        input?.focus();
      }}
    >
      <Glyph name="close" />
    </button>
  {:else if keys}
    <kbd aria-hidden="true">{keys}</kbd>
  {/if}
</div>

<style>
  .search {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    height: var(--row);
    padding-inline: 9px 4px;
    border: 1px solid var(--edge);
    border-radius: var(--round);
    background: var(--paper);
    color: var(--ink-soft);
  }

  .search:focus-within {
    border-color: var(--indigo);
    box-shadow: 0 0 0 1px var(--indigo);
  }

  input {
    flex: 1;
    min-width: 0;
    height: 100%;
    padding: 0;
    border: 0;
    background: none;
    color: var(--ink);
    outline: none;
    text-overflow: ellipsis;
  }

  kbd {
    margin-inline-end: 5px;
    font: var(--small);
  }

  .search:focus-within kbd {
    display: none;
  }

  button {
    display: grid;
    width: 24px;
    height: 24px;
    place-items: center;
    border-radius: 4px;
  }

  button:hover {
    background: var(--hover);
    color: var(--ink);
  }

  button:focus-visible {
    outline-offset: 0;
  }
</style>
