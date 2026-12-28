<!--
@component
Settings that belong together, on one sheet. It is gone if a search finds none of them.
-->
<script lang="ts">
  import type { Snippet } from "svelte";

  let { children }: { children: Snippet } = $props();
</script>

<div class="group">{@render children()}</div>

<style>
  .group {
    padding-inline: 18px;
    border-radius: var(--round-large);
    background: var(--mist);
  }

  .group:not(:has(> :global(.setting))) {
    display: none;
  }

  .group + :global(.group) {
    margin-top: 12px;
  }
</style>
