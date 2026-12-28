<!--
@component
A dot in the colour of a kind of files, for the legend. Rows of files have a `FileIcon`.
-->
<script lang="ts">
  import type { Kind } from "$lib/api/types";

  interface Props {
    kind: Kind;
    size?: number;
  }
  let { kind, size = 10 }: Props = $props();
</script>

<span class="patch" style:width="{size}px" style:height="{size}px" style:background="var(--{kind})"
></span>

<style>
  .patch {
    display: inline-block;
    border-radius: 50%;
    flex: none;
  }
</style>
