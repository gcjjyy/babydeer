<!--
@component
Name of a file or folder with the patch of its kind.
-->
<script lang="ts">
  import Glyph from "./Glyph.svelte";
  import type { Kind } from "$lib/api/types";
  import { t } from "$lib/i18n/index.svelte";
  import LongName from "./LongName.svelte";
  import Patch from "./Patch.svelte";
  import { ifCutOff, tooltip } from "./tips.svelte";

  interface Props {
    name: string;
    folder?: boolean;
    kind?: Kind;
    linkTarget?: string | null;
    locked?: boolean;
    /** Tooltip, e.g. the whole path. Otherwise names that are cut off have one. */
    hint?: string;
  }
  let { name, folder = false, kind = "other", linkTarget, locked = false, hint }: Props = $props();
</script>

<span class="file" {@attach tooltip((element) => hint ?? (ifCutOff(element) ? name : null))}>
  <span class="mark">
    {#if folder}
      <Glyph name="folder" aria-label={t("kinds.folder", { count: 1 })} />
    {:else}
      <Patch {kind} />
    {/if}
  </span>
  <LongName {name} />
  {#if linkTarget}
    <span class="link"><Glyph name="arrowRight" size={12} /><LongName name={linkTarget} /></span>
  {/if}
  {#if locked}
    <Glyph name="lock" size={12} class="lock" aria-label={t("common.encrypted")} />
  {/if}
</span>

<style>
  .file {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
  }

  .mark {
    display: grid;
    flex: none;
    width: 16px;
    place-items: center;
    color: var(--ink-soft);
  }

  .link {
    display: flex;
    flex-shrink: 2;
    align-items: center;
    gap: 6px;
    min-width: 0;
    color: var(--ink-soft);
  }

  .link :global(svg:dir(rtl)) {
    transform: scaleX(-1);
  }

  .file :global(.lock) {
    color: var(--ink-soft);
  }
</style>
