<!-- A job summary expands to the files written by that extraction. -->
<script lang="ts">
  import { headline } from "$lib/api/problem";
  import { getApp } from "$lib/app.svelte";
  import Button from "$lib/components/Button.svelte";
  import Glyph from "$lib/components/Glyph.svelte";
  import LongName from "$lib/components/LongName.svelte";
  import { tooltip } from "$lib/components/tips.svelte";
  import { formatDate, formatDuration, formatSize } from "$lib/i18n/format";
  import { t } from "$lib/i18n/index.svelte";
  import type { JobQueue } from "$lib/jobs/queue.svelte";
  import { fileName, parentFolder, visiblePath } from "$lib/paths";

  interface Props {
    entry: JobQueue["history"][number];
    paths: readonly string[];
    searching: boolean;
    onerror: (error: unknown) => void;
  }

  let { entry, paths, searching, onerror }: Props = $props();
  const { backend } = getApp();
  const page = 32;
  let open = $derived(searching && paths.length > 0);
  let shown = $derived(Math.min(page, paths.length));
</script>

{#snippet reveal(path: string)}
  <Button
    look="quiet"
    label={t("jobs.showInFolder")}
    onclick={() => backend.reveal(path).catch(onerror)}
  >
    <Glyph name="openFolder" />
  </Button>
{/snippet}

<li>
  <div class="row">
    <div class="name">
      <LongName name={visiblePath(entry.name)} />
      <small>{t(entry.action, { count: entry.count })} · {formatDate(entry.ended)}</small>
    </div>
    <div class={["outcome", { failed: entry.outcome !== "done" }]}>
      {t(
        entry.outcome === "done"
          ? "jobs.done"
          : entry.outcome === "cancelled"
            ? "jobs.cancelled"
            : "jobs.failed",
      )}
      <small>
        {#if entry.problem}
          {headline({ code: entry.problem, message: "", path: null })}
        {:else}
          {t("jobs.sizeAndTime", {
            size: formatSize(entry.bytes),
            time: formatDuration(entry.seconds),
          })}
        {/if}
      </small>
    </div>
    {#if paths.length}
      <Button look="quiet" aria-expanded={open} onclick={() => (open = !open)}>
        {t("common.files", { count: paths.length })}
        <Glyph name={open ? "chevronUp" : "chevronDown"} />
      </Button>
    {/if}
    {#if entry.output}{@render reveal(entry.output)}{/if}
  </div>
  {#if open && paths.length}
    <div class="files">
      {#each paths.slice(0, shown) as path}
        <div class="row">
          <div class="name" {@attach tooltip(() => visiblePath(path))}>
            <LongName name={visiblePath(fileName(path))} />
            <small><bdi>{visiblePath(parentFolder(path))}</bdi></small>
          </div>
          {@render reveal(path)}
        </div>
      {/each}
      {#if shown < paths.length}
        <Button look="quiet" onclick={() => (shown += page)}>{t("archive.moreResults")}</Button>
      {/if}
    </div>
  {/if}
</li>

<style>
  li {
    background: var(--paper);
    border-bottom: 1px solid var(--seam);
  }
  .row {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px var(--margin);
  }
  .name {
    flex: 1;
    min-width: 0;
  }
  .outcome {
    width: 29%;
    min-width: 0;
    font-weight: 500;
  }
  .failed {
    color: var(--safflower);
  }
  small {
    display: block;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font: var(--small);
    color: var(--ink-soft);
  }
  .files {
    padding-inline-start: var(--margin);
    background: var(--mist);
  }
  .files .row {
    padding-block: 6px;
  }
</style>
