<!--
@component
A file name. When there is not enough room for all of it, the middle is left out,
so that the extension and the number before it stay readable.
-->
<script lang="ts">
  import { splitName } from "$lib/paths";

  interface Props {
    name: string;
    /** How many characters at the end always stay, if it is not the extension. */
    keep?: number;
  }
  let { name, keep }: Props = $props();

  const parts = $derived(splitName(name, keep));
</script>

<!--
Screen readers would read the two halves as two words. The direction is that of
the name, because the halves have to stay in order.
-->
<span class="name" dir="auto">
  <span class="visually-hidden">{name}</span>
  <span class="start" aria-hidden="true">{parts[0]}</span>
  <span class="end" aria-hidden="true">{parts[1]}</span>
</span>

<style>
  .name {
    position: relative;
    display: flex;
    min-width: 0;
  }

  .start {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: pre;
  }

  .end {
    flex: none;
    white-space: pre;
  }
</style>
