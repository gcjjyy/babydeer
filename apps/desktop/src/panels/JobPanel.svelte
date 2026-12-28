<!--
@component
The panel a job needs, if any: a question while it is running, or what went wrong.
-->
<script lang="ts">
  import { getApp } from "$lib/app.svelte";
  import { remedyFor } from "$lib/jobs/actions";
  import type { JobRunner } from "$lib/jobs/runner.svelte";
  import QuestionPanel from "./QuestionPanel.svelte";
  import ResultPanel from "./ResultPanel.svelte";

  interface Props {
    runner: JobRunner;
    retry?: () => void;
    /** Lets the user choose another folder first. */
    elsewhere?: () => void;
  }
  let { runner, retry, elsewhere }: Props = $props();

  const { backend } = getApp();
</script>

{#if runner.job?.question}
  <QuestionPanel job={runner.job} />
{:else if runner.job && runner.trouble}
  <ResultPanel
    job={runner.job}
    main={remedyFor(runner.job, backend, { retry, elsewhere })}
    onclose={() => runner.settle()}
  />
{/if}
