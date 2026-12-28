<!--
@component
Header of a view that was opened from another one: the way back and a title.
Anything else at the end of the header are the children.
-->
<script lang="ts">
  import Glyph from "./Glyph.svelte";
  import type { Snippet } from "svelte";
  import { t } from "$lib/i18n/index.svelte";
  import Button from "./Button.svelte";

  interface Props {
    title: string;
    /** A few words about it, below the title. */
    note?: string | undefined;
    onback: () => void;
    children?: Snippet;
  }
  let { title, note, onback, children }: Props = $props();
</script>

<Button look="quiet" label={t("common.back")} onclick={onback}>
  <Glyph name="arrowLeft" class="back" />
</Button>
<div>
  <h1>{title}</h1>
  {#if note}<p class="numbers">{note}</p>{/if}
</div>
{@render children?.()}

<style>
  div {
    flex: 1;
    min-width: 0;
  }

  p {
    font: var(--small);
    color: var(--ink-soft);
  }

  h1 {
    overflow: hidden;
    font: var(--title);
    line-height: 20px;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  :global(.back:dir(rtl)) {
    transform: scaleX(-1);
  }
</style>
