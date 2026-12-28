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
    onback: () => void;
    children?: Snippet;
  }
  let { title, onback, children }: Props = $props();
</script>

<Button look="quiet" label={t("common.back")} onclick={onback}>
  <Glyph name="arrowLeft" class="back" />
</Button>
<h1>{title}</h1>
{@render children?.()}

<style>
  h1 {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    font: var(--title);
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  :global(.back:dir(rtl)) {
    transform: scaleX(-1);
  }
</style>
