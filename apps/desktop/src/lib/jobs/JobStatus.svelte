<!--
@component
What a running job is doing right now, for the doorstep. Afterwards, what came
out of it.
-->
<script lang="ts">
  import { formatRemaining, formatSpeed } from "$lib/i18n/format";
  import { t } from "$lib/i18n/index.svelte";
  import LongName from "$lib/components/LongName.svelte";
  import FileIcon from "$lib/components/FileIcon.svelte";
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
  <div class="now numbers">
    <span class="icon">
      {#if progress?.current}<FileIcon kind={job.kind} size={26} />{/if}
    </span>
    <div class="text">
      <strong title={progress?.current ?? undefined}>
        {#if progress?.current}<LongName name={fileName(progress.current)} />{/if}
      </strong>
      <small>
        <span class="what">{describeJob(job.request)}</span>
        {#if !compact}
          {#if job.paused}
            <span>{t("jobs.paused")}</span>
          {:else if progress}
            {#if progress.remaining != null}
              <span>{t("jobs.timeLeft")} {formatRemaining(progress.remaining)}</span>
            {/if}
            {#if progress.speed}<span class="speed">{formatSpeed(progress.speed)}</span>{/if}
          {/if}
        {/if}
      </small>
    </div>
  </div>
{/if}

<style>
  .result {
    min-width: 0;
  }

  .waiting {
    position: absolute;
  }

  .now {
    display: flex;
    flex: 1;
    align-items: center;
    gap: 10px;
    min-width: 0;
  }

  .icon {
    flex: none;
    width: 26px;
    height: 26px;
  }

  .text {
    flex: 1;
    min-width: 0;
  }

  strong {
    display: block;
    min-height: 20px;
    overflow: hidden;
    font-weight: 600;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  small {
    display: block;
    overflow: hidden;
    font: var(--small);
    color: var(--ink-soft);
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  small span:not(:last-child) {
    margin-inline-end: 10px;
  }

  @media (max-width: 700px) {
    .speed {
      display: none;
    }
  }
</style>
