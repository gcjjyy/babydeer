<!--
@component
What is shown instead of the files as long as they cannot be read: a house whose
door is closed or, if this is no archive, an unfinished house.
-->
<script lang="ts">
  import House from "$lib/components/House.svelte";
  import type { ArchiveState } from "./state.svelte";

  interface Props {
    archive: ArchiveState;
  }
  let { archive }: Props = $props();
</script>

{#if archive.status !== "opening"}
  <div>
    {#if archive.status === "locked"}<House closed />{:else}<House parts={["ground"]} />{/if}
  </div>
{/if}

<style>
  div {
    display: flex;
    flex: 1;
    min-height: 0;
    padding-top: 24px;
    background: var(--sky);
    overflow: hidden;
  }
</style>
