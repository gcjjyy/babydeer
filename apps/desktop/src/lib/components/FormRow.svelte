<!--
@component
One line of a form: what it is about, and the control for it. Screen readers get the
name from the control, which has a hidden label of its own.
-->
<script lang="ts">
  import type { Snippet } from "svelte";

  interface Props {
    label?: string;
    children: Snippet;
  }
  let { label, children }: Props = $props();
</script>

<div class="row">
  <span class="label" aria-hidden="true">{label}</span>
  <div class="control">{@render children()}</div>
</div>

<style>
  .row {
    display: grid;
    grid-template-columns: 112px minmax(0, 1fr);
    gap: 0 16px;
  }

  .label {
    padding-block: 6px;
    font-weight: 500;
  }

  .control {
    min-width: 0;
  }
</style>
