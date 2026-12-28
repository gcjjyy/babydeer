<!--
@component
What is shown instead of the files as long as they cannot be read: the fawn waits for the
password or, if this is no archive, lets its ears hang.
-->
<script lang="ts">
  import Fawn from "$lib/components/Fawn.svelte";
  import type { ArchiveState } from "./state.svelte";

  interface Props {
    archive: ArchiveState;
  }
  let { archive }: Props = $props();
</script>

{#if archive.status !== "opening"}
  <div>
    <Fawn mood={archive.status === "locked" ? "calm" : "sad"} />
  </div>
{/if}

<style>
  div {
    display: flex;
    flex: 1;
    align-items: end;
    justify-content: center;
    min-height: 0;
    margin: 0 var(--margin) var(--margin);
    padding-top: 24px;
    border-radius: 26px;
    background: var(--meadow);
    overflow: hidden;
  }

  div > :global(svg) {
    width: auto;
    max-width: 80%;
    height: min(100%, 260px);
  }
</style>
