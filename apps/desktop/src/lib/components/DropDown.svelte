<!--
@component
A field that shows a value and opens a menu for changing it.
-->
<script lang="ts">
  import Glyph from "./Glyph.svelte";
  import { menuButton, type MenuEntry } from "./popup.svelte";
  import { ifCutOff, tooltip } from "./tips.svelte";

  interface Props {
    label: string;
    hideLabel?: boolean;
    value: string;
    entries: () => MenuEntry[];
    role?: "menu" | "listbox";
    disabled?: boolean;
    /** Longer form of the value, e.g. the whole path of a folder. */
    detail?: string;
  }
  let {
    label,
    hideLabel = false,
    value,
    entries,
    role = "menu",
    disabled = false,
    detail,
  }: Props = $props();

  const id = $props.id();
</script>

<div class="select">
  <span id="{id}-label" class={["label", { "visually-hidden": hideLabel }]}>{label}</span>
  <button
    type="button"
    {id}
    {disabled}
    aria-labelledby="{id}-label {id}"
    {@attach menuButton(entries, { role, label })}
    {@attach tooltip((element) => detail ?? ifCutOff(element.querySelector(".value")!))}
  >
    <span class="value">{value}</span>
    <Glyph name="chevronDown" />
  </button>
</div>

<style>
  .select {
    display: grid;
    gap: 4px;
    min-width: 0;
  }

  .label {
    font-weight: 500;
  }

  button {
    display: flex;
    align-items: center;
    gap: 8px;
    height: var(--row);
    padding-inline: 10px 8px;
    border: 1px solid var(--edge);
    border-radius: var(--round);
    background: var(--paper);
  }

  button:hover {
    background: linear-gradient(var(--hover), var(--hover)) var(--paper);
  }

  button:disabled {
    opacity: 0.6;
  }

  button :global(svg) {
    color: var(--ink-soft);
  }

  .value {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
</style>
