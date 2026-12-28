<!--
@component
The small patch that marks the kind of a file.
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
    flex: none;
  }
</style>
