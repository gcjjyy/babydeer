<!--
@component
One setting: what it is about, a sentence about it, and its control. If something is
being searched for, only settings that fit are there.
-->
<script lang="ts">
  import type { Snippet } from "svelte";
  import { t } from "$lib/i18n/index.svelte";
  import { hintOf, type SettingId } from "./pages";
  import { getSettings } from "./state.svelte";

  interface Props {
    id: SettingId;
    /** `below` is for controls that need the whole width, `own` for those with a label. */
    layout?: "beside" | "below" | "own";
    /** Replaces the usual explanation. */
    hint?: string | null;
    children: Snippet;
  }
  let { id, layout = "beside", hint, children }: Props = $props();

  const settings = getSettings();
  const text = $derived(hint === undefined ? hintOf(id) : hint);
</script>

{#if settings.shows(id)}
  <div class={["setting", layout]}>
    {#if layout !== "own"}
      <div>
        <h3>{t(`settings.${id}`)}</h3>
        {#if text}<p>{text}</p>{/if}
      </div>
    {/if}
    <div class="control">{@render children()}</div>
  </div>
{/if}

<style>
  .setting {
    padding-block: 12px;
    border-bottom: 1px solid var(--seam);
  }

  .setting:last-child {
    border-bottom: 0;
  }

  .beside {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(0, 220px);
    align-items: center;
    gap: 4px 24px;
  }

  .below {
    display: grid;
    gap: 10px;
  }

  h3 {
    font: inherit;
    font-weight: 600;
  }

  p {
    font: var(--small);
    color: var(--ink-soft);
  }

  .control {
    min-width: 0;
  }

  .beside > .control > :global(.button) {
    display: flex;
    margin-inline-start: auto;
  }

  /* Texts need room; the controls can go below them. */
  @media (max-width: 719px) {
    .beside {
      grid-template-columns: minmax(0, 1fr);
    }
  }
</style>
