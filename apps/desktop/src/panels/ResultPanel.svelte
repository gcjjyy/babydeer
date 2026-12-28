<!--
@component
What went wrong in a job and what can be done about it.
-->
<script lang="ts">
  import { advise, explain } from "$lib/api/problem";
  import Button from "$lib/components/Button.svelte";
  import CopyDetails from "$lib/components/CopyDetails.svelte";
  import FileName from "$lib/components/FileName.svelte";
  import type { MainAction } from "$lib/components/Doorstep.svelte";
  import Panel from "$lib/components/Panel.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import { describeResult } from "$lib/jobs/describe";
  import type { JobState } from "$lib/jobs/job.svelte";
  import { kindOf } from "$lib/kinds";
  import { fileName } from "$lib/paths";

  interface Props {
    job: JobState;
    main?: MainAction | undefined;
    /** Offers to rescue what is left of a damaged archive. */
    onrepair?: (() => void) | undefined;
    onclose: () => void;
  }
  let { job, main, onrepair, onclose }: Props = $props();

  /** A list of thousands helps nobody; the details that can be copied have them all. */
  const LISTED = 100;

  const result = $derived(job.result!);
  const problems = $derived(result.error ? [result.error] : result.problems);
  const { title, detail } = $derived(describeResult(job.request, result));
  /** That for the first problem; all of them would help nobody. */
  const advice = $derived(detail ?? (problems[0] && advise(problems[0])));
</script>

<Panel {title} {main} closeAs="cross" {onclose}>
  {#if !result.error}
    <ul>
      {#each problems.slice(0, LISTED) as problem, i (i)}
        {const path = $derived(problem.path ?? "")}
        <li>
          <FileName name={fileName(path)} kind={kindOf(path)} hint={path} />
          <span class="reason">{explain(problem)}</span>
        </li>
      {/each}
      {#if problems.length > LISTED}
        <li class="reason">{t("jobs.moreProblems", { count: problems.length - LISTED })}</li>
      {/if}
    </ul>
  {/if}
  {#if advice}<p class="selectable">{advice}</p>{/if}
  {#snippet actions()}
    <CopyDetails {problems} />
    {#if onrepair}<Button onclick={onrepair}>{t("jobs.repairArchive")}</Button>{/if}
  {/snippet}
</Panel>

<style>
  ul {
    max-height: 160px;
    margin-block: 4px 12px;
    overflow-y: auto;
  }

  li {
    display: grid;
    grid-template-columns: minmax(0, 320px) minmax(0, 1fr);
    align-items: center;
    gap: 24px;
    min-height: 24px;
  }

  .reason,
  p {
    color: var(--ink-soft);
  }
</style>
