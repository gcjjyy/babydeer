<!--
@component
Something on the doorstep that can be changed: a label and, below it, the current
value, which opens a menu.
-->
<script lang="ts">
  import Glyph from "./Glyph.svelte";
  import { menuButton, type MenuEntry } from "./popup.svelte";
  import { ifCutOff, tooltip } from "./tips.svelte";

  interface Props {
    label: string;
    value: string;
    entries: () => MenuEntry[];
    /** Longer form of the value, e.g. the whole path of a folder. */
    detail?: string;
  }
  let { label, value, entries, detail }: Props = $props();
</script>

<button
  type="button"
  {@attach menuButton(entries, { label })}
  {@attach tooltip((element) => detail ?? ifCutOff(element.querySelector(".value")!))}
>
  <span class="label">{label}</span>
  <span class="line">
    <span class="value" dir="auto">{value}</span>
    <Glyph name="chevronDown" size={14} />
  </span>
</button>

<style>
  button {
    min-width: 0;
    padding: 4px 8px;
    border-radius: var(--round);
  }

  /* The text is aligned with everything else at the edge of the window. */
  button:first-child {
    margin-inline-start: -8px;
  }

  button:hover,
  button:global([aria-expanded="true"]) {
    background: var(--hover);
  }

  .label {
    display: block;
    margin-bottom: 2px;
    overflow: hidden;
    font: var(--small);
    color: var(--ink-soft);
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .line {
    display: flex;
    align-items: center;
    gap: 4px;
    font-weight: 500;
  }

  .line :global(svg) {
    color: var(--ink-soft);
  }

  .value {
    min-width: 0;
    max-width: 240px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
</style>
