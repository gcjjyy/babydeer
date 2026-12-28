<!--
@component
Something on the doorstep that can be changed: a label and, below it, the current
value, which opens a menu.
-->
<script lang="ts">
  import Glyph from "./Glyph.svelte";
  import type { GlyphName } from "./glyphs";
  import { menuButton, type MenuEntry } from "./popup.svelte";
  import { ifCutOff, tooltip } from "./tips.svelte";

  interface Props {
    label: string;
    value: string;
    entries: () => MenuEntry[];
    /** Longer form of the value, e.g. the whole path of a folder. */
    detail?: string;
    icon?: GlyphName;
  }
  let { label, value, entries, detail, icon }: Props = $props();
</script>

<button
  type="button"
  {@attach menuButton(entries, { label })}
  {@attach tooltip((element) => detail ?? ifCutOff(element.querySelector(".value")!))}
>
  {#if icon}<Glyph name={icon} size={18} />{/if}
  <span class="text">
    <span class="label">{label}</span>
    <span class="value" dir="auto">{value}</span>
  </span>
  <Glyph name="chevronDown" size={14} />
</button>

<style>
  button {
    display: flex;
    align-items: center;
    gap: 9px;
    min-width: 0;
    height: 44px;
    padding-inline: 12px;
    border-radius: 14px;
    background: var(--mist);
  }

  .text {
    min-width: 0;
  }

  button:hover,
  button:global([aria-expanded="true"]) {
    background: linear-gradient(var(--hover), var(--hover)) var(--mist);
  }

  .label {
    display: block;
    overflow: hidden;
    font: 11px/14px var(--font);
    color: var(--ink-soft);
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  button > :global(svg) {
    color: var(--ink-soft);
  }

  .value {
    display: block;
    max-width: 240px;
    font-weight: 600;
    line-height: 18px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
</style>
