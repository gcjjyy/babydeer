<!--
@component
Percentage and amounts below the strip while a job is running.
-->
<script lang="ts">
  import {
    formatNumber,
    formatPercent,
    formatRemaining,
    formatSize,
    formatSpeed,
  } from "$lib/i18n/format";
  import { t } from "$lib/i18n/index.svelte";
  import type { JobState } from "./job.svelte";

  interface Props {
    job: JobState;
    compact?: boolean;
  }
  let { job, compact = false }: Props = $props();

  const progress = $derived(job.progress);
</script>

<div class={["progress numbers", { compact }]}>
  <div class="amounts">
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
    {#if !compact && progress?.speed && job.running && !job.paused}
      <span class="speed">{formatSpeed(progress.speed)}</span>
    {/if}
  </div>
  {#if job.done !== null}<strong>{formatPercent(job.done)}</strong>{/if}
  {#if compact && job.running}
    <div class="timing">
      {#if job.paused}
        <span>{t("jobs.paused")}</span>
      {:else if progress}
        {#if progress.remaining != null}
          <span>{t("jobs.timeLeft")} {formatRemaining(progress.remaining)}</span>
        {/if}
        {#if progress.speed}<span>{formatSpeed(progress.speed)}</span>{/if}
      {/if}
    </div>
  {/if}
</div>

<style>
  .progress {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto;
    gap: 4px 12px;
    align-items: start;
    min-height: 24px;
    margin-top: 6px;
    padding-inline: var(--margin);
    font: var(--small);
    line-height: 20px;
    color: var(--ink-soft);
  }

  .amounts,
  .timing {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 2px 14px;
  }

  .amounts {
    min-height: 24px;
  }

  .compact .amounts {
    font: var(--normal);
    color: var(--ink);
  }

  .timing {
    grid-column: 1 / -1;
    min-height: 20px;
  }

  span {
    overflow-wrap: anywhere;
  }

  strong {
    color: var(--ink);
    font: var(--title);
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }

  @media (min-width: 701px) {
    .speed {
      display: none;
    }
  }
</style>
