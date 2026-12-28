<!--
@component
Percentage and amounts below the strip while a job is running.
-->
<script lang="ts">
  import { formatNumber, formatPercent, formatSize, formatSpeed } from "$lib/i18n/format";
  import { t } from "$lib/i18n/index.svelte";
  import type { JobState } from "./job.svelte";

  interface Props {
    job: JobState;
  }
  let { job }: Props = $props();

  const progress = $derived(job.progress);
</script>

<div class="progress numbers">
  {#if progress?.totalFiles}
    {const done = $derived(formatNumber(progress.doneFiles))}
    <span>{t("jobs.filesDone", { done, count: progress.totalFiles })}</span>
  {/if}
  {#if progress?.totalBytes}
    <span>
      {t("jobs.sizeDone", {
        done: formatSize(progress.doneBytes),
        total: formatSize(progress.totalBytes),
      })}
    </span>
  {/if}
  {#if progress?.speed && job.running && !job.paused}
    <span class="speed">{formatSpeed(progress.speed)}</span>
  {/if}
  {#if job.done !== null}<strong>{formatPercent(job.done)}</strong>{/if}
</div>

<style>
  .progress {
    display: flex;
    align-items: center;
    gap: 14px;
    min-width: 0;
    height: 24px;
    padding-inline: var(--margin);
    font: var(--small);
    color: var(--ink-soft);
    white-space: nowrap;
  }

  span {
    overflow: hidden;
    text-overflow: ellipsis;
  }

  strong {
    margin-inline-start: auto;
    color: var(--ink);
    font: var(--title);
    font-variant-numeric: tabular-nums;
  }

  @media (min-width: 701px) {
    .speed {
      display: none;
    }
  }
</style>
