<!--
@component
Something failed that is not a job: what happened and what to do next.
-->
<script lang="ts">
  import { advise, headline } from "$lib/api/problem";
  import type { Problem } from "$lib/api/types";
  import CopyDetails from "$lib/components/CopyDetails.svelte";
  import type { MainAction } from "$lib/components/Doorstep.svelte";
  import Panel from "$lib/components/Panel.svelte";

  interface Props {
    problem: Problem;
    main?: MainAction | undefined;
    onclose: () => void;
  }
  let { problem, main, onclose }: Props = $props();

  const advice = $derived(advise(problem));
</script>

<Panel title={headline(problem)} {main} closeAs={main ? "cross" : "button"} {onclose}>
  {#if advice}<p>{advice}</p>{/if}
  {#snippet actions()}<CopyDetails problems={[problem]} />{/snippet}
</Panel>

<style>
  p {
    color: var(--ink-soft);
  }
</style>
