<!--
@component
Takes the place of content that is missing: what is the matter and what to do
next. The buttons are the children.
-->
<script lang="ts">
  import type { Snippet } from "svelte";

  interface Props {
    title: string;
    text?: string | undefined;
    children?: Snippet;
  }
  let { title, text, children }: Props = $props();
</script>

<div class="message">
  <h2 class="selectable">{title}</h2>
  {#if text}<p class="selectable">{text}</p>{/if}
  {#if children}<div class="actions">{@render children()}</div>{/if}
</div>

<style>
  .message {
    max-width: 480px;
    padding: 24px var(--margin);
  }

  h2 {
    font: var(--title);
    text-wrap: balance;
    overflow-wrap: anywhere;
  }

  p {
    margin-top: 4px;
    color: var(--ink-soft);
  }

  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    margin-top: 16px;
  }
</style>
