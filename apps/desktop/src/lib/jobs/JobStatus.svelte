<!--
@component
What a running job is doing right now, for the doorstep. Afterwards, what came
out of it.
-->
<script lang="ts">
  import { formatRemaining, formatSpeed } from "$lib/i18n/format";
  import { t } from "$lib/i18n/index.svelte";
  import LongName from "$lib/components/LongName.svelte";
  import Patch from "$lib/components/Patch.svelte";
  import { fileName } from "$lib/paths";
  import { describeJob, describeResult } from "./describe";
  import type { JobState } from "./job.svelte";

  interface Props {
    job: JobState;
    compact?: boolean;
  }
  let { job, compact = false }: Props = $props();

  const progress = $derived(job.progress);
  const result = $derived(job.result && describeResult(job.request, job.result));
</script>

<!-- Here from the beginning: screen readers only tell what changes in it. -->
<div class={["result", { waiting: !result }]} role="status">
  {#if result}
    <strong>{result.title}</strong>
    {#if result.detail}<small>{result.detail}</small>{/if}
  {/if}
</div>
{#if !result}
  <dl class="numbers">
    <div class="file">
      <dt>{describeJob(job.request)}</dt>
      <dd title={progress?.current ?? undefined}>
        {#if progress?.current}
          <Patch kind={job.kind} />
          <LongName name={fileName(progress.current)} />
        {/if}
      </dd>
    </div>
    {#if !compact}
      <!-- The label waits for the number; its place is kept. -->
      <div class="left">
        {#if job.paused || progress?.remaining != null}
          <dt>{t("jobs.timeLeft")}</dt>
          <dd>{job.paused ? t("jobs.paused") : formatRemaining(progress!.remaining!)}</dd>
        {/if}
      </div>
      <div class="speed">
        {#if progress && !job.paused}
          <dt>{t("jobs.speed")}</dt>
          <dd>{formatSpeed(progress.speed)}</dd>
        {/if}
      </div>
    {/if}
  </dl>
{/if}

<style>
  .result {
    min-width: 0;
  }

  .waiting {
    position: absolute;
  }

  strong {
    display: block;
    overflow: hidden;
    font-weight: 600;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  small,
  dt {
    display: block;
    overflow: hidden;
    font: var(--small);
    color: var(--ink-soft);
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  dl {
    display: flex;
    flex: 1;
    gap: 24px;
    min-width: 0;
  }

  dt {
    margin-bottom: 2px;
  }

  dd {
    display: flex;
    align-items: center;
    gap: 6px;
    height: 20px;
    margin: 0;
    font-weight: 500;
  }

  /* Fixed widths, so that nothing jumps when the numbers change. */
  .file {
    flex: 0 1 300px;
    min-width: 0;
  }

  .left {
    flex: none;
    width: 120px;
  }

  .speed {
    flex: none;
    width: 88px;
  }

  @media (max-width: 700px) {
    .speed {
      display: none;
    }
  }
</style>
