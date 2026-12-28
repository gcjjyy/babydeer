<!--
@component
A batch of independent jobs. Choose the action and destination before adding files.
The next job starts only when the preceding one has finished writing.
-->
<script lang="ts">
  import Glyph from "$lib/components/Glyph.svelte";
  import { onDestroy } from "svelte";
  import { asProblem, headline } from "$lib/api/problem";
  import type { Problem } from "$lib/api/types";
  import { getApp } from "$lib/app.svelte";
  import Button from "$lib/components/Button.svelte";
  import Doorstep from "$lib/components/Doorstep.svelte";
  import FolderField from "$lib/components/FolderField.svelte";
  import Frame from "$lib/components/Frame.svelte";
  import LongName from "$lib/components/LongName.svelte";
  import Panel from "$lib/components/Panel.svelte";
  import ProgressBar from "$lib/components/ProgressBar.svelte";
  import Select from "$lib/components/Select.svelte";
  import { tooltip } from "$lib/components/tips.svelte";
  import {
    formatDate,
    formatDuration,
    formatNumber,
    formatPercent,
    formatRemaining,
    formatSize,
  } from "$lib/i18n/format";
  import { t } from "$lib/i18n/index.svelte";
  import { fileName } from "$lib/paths";
  import type { Destination } from "$lib/places";
  import ProblemPanel from "../../panels/ProblemPanel.svelte";
  import QuestionPanel from "../../panels/QuestionPanel.svelte";
  import { fitTo, optionsOf } from "../create/options";
  import { actions, describeJob, entryCount, jobLabel } from "$lib/jobs/describe";
  import JobButtons from "$lib/jobs/JobButtons.svelte";
  import JobStatus from "$lib/jobs/JobStatus.svelte";
  import type { Operation } from "$lib/jobs/queue.svelte";

  const app = getApp();
  const { queue, backend } = app;
  const powerActions = {
    none: "jobs.powerNone",
    sleep: "jobs.powerSleep",
    shutdown: "jobs.powerShutdown",
  } as const;
  type Power = keyof typeof powerActions;
  const formats = app.startup.formats.filter((f) => f.write?.multipleFiles);
  let action = $state<Operation>("extract");
  let power = $state<Power>("none");
  let seconds = $state(0);
  let dialog = $state(false);
  let problem: Problem | null = $state.raw(null);
  let destination: Destination = $state.raw(app.settings.extract.destination);
  let format = $state(app.settings.create.format);
  const job = $derived(queue.active);
  const { stats } = $derived(queue);
  const writing = $derived(action === "create" || action === "convert");
  const selected = $derived(formats.find((f) => f.id === format) ?? formats[0]);
  const locked = $derived(seconds > 0 || dialog);

  let picking = $state(false);
  let left = false;
  let later: (() => void)[] = [];

  // A file dialog can return after a different action or a drop. Keep the
  // settings of each selection and append them in the order they began.
  function selection() {
    const kind = action;
    const target = destination;
    const settings = app.settings;
    const options = selected && fitTo(selected, optionsOf(settings.create));
    return (paths: string[]) => queue.add(kind, paths, settings, target, options);
  }

  function add(paths: string[]) {
    if (locked || !paths.length) return;
    const append = selection();
    if (picking) later.push(() => append(paths));
    else append(paths);
  }

  async function choose(folder = false) {
    if (picking || locked) return;
    const append = selection();
    const archives = action !== "create";
    const title = t(archives ? "create.addArchives" : "create.addFiles");
    picking = true;
    try {
      if (folder) {
        const path = await app.chooseFolder(t("create.addFolder"), null);
        if (!left && path) append([path]);
      } else {
        const paths = await backend.chooseFiles({ title, multiple: true, archives });
        if (!left) append(paths);
      }
    } catch (error) {
      problem = asProblem(error);
    } finally {
      picking = false;
      if (!left) for (const append of later) append();
      later = [];
    }
  }

  let dragged: string[] = [];
  $effect(() =>
    backend.onDrop(({ phase, paths }) => {
      if (phase === "leave") dragged = [];
      else if (phase === "drop") {
        add(paths.length ? paths : dragged);
        dragged = [];
      } else if (paths.length) dragged = paths;
    }),
  );

  // An action applies to just one successful run. Closing or leaving this view
  // disarms the timer. The native confirmation still has the last word.
  let timer: ReturnType<typeof setInterval> | undefined;
  function disarm() {
    clearInterval(timer);
    seconds = 0;
    power = "none";
  }

  onDestroy(() => {
    left = true;
    disarm();
    if (!app.settings.remember) queue.clearHistory();
  });

  async function run() {
    if (locked || picking || queue.active) return;
    const success = await queue.run();
    if (!success || picking || left || power === "none" || app.closing || app.unsaved)
      return disarm();
    seconds = 30;
    timer = setInterval(() => {
      if (--seconds > 0) return;
      const action = power;
      disarm();
      if (
        action === "none" ||
        queue.total === 0 ||
        queue.waiting.length ||
        queue.active ||
        app.unsaved ||
        app.closing
      )
        return;
      dialog = true;
      void backend
        .power(action)
        .catch((error) => (problem = asProblem(error)))
        .finally(() => (dialog = false));
    }, 1000);
  }
</script>

{#snippet panel()}
  {#if job?.question}
    <QuestionPanel {job} />
  {:else if seconds > 0}
    <Panel title={t(powerActions[power])} closeLabel={t("common.cancel")} onclose={disarm}>
      <p>{t("jobs.timeLeft")} · {formatDuration(seconds)}</p>
    </Panel>
  {:else if problem}
    <ProblemPanel {problem} onclose={() => (problem = null)} />
  {/if}
{/snippet}

<Frame panel={job?.question || seconds || problem ? panel : undefined}>
  {#snippet header()}
    <Button
      look="quiet"
      label={t("common.back")}
      disabled={!!job || dialog}
      onclick={() => app.back()}
    >
      <Glyph name="arrowLeft" />
    </Button>
    <h1>{t("jobs.queue")}</h1>
    {#if queue.retryCount > 0 && !job && !queue.waiting.length}
      <Button
        disabled={picking || locked}
        onclick={() => {
          queue.retry();
          void run();
        }}
      >
        {t("jobs.retryFailed")} ({formatNumber(queue.retryCount)})
      </Button>
    {/if}
  {/snippet}

  <div class="toolbar" inert={locked}>
    <Select
      label={t("jobs.operation")}
      hideLabel
      options={Object.entries(actions).map(([value, key]) => ({
        value: value as Operation,
        label: t(key),
      }))}
      value={action}
      onchange={(value) => {
        action = value;
        destination =
          value === "extract" ? app.settings.extract.destination : app.settings.create.destination;
      }}
    />
    {#if writing && selected}
      <Select
        label={t("create.format")}
        hideLabel
        options={formats.map((f) => ({ value: f.id, label: f.name }))}
        value={selected.id}
        onchange={(value) => (format = value)}
      />
    {/if}
    {#if action !== "test"}
      <FolderField
        look="field"
        label={t(writing ? "create.folder" : "archive.extractTo")}
        title={t(writing ? "create.chooseFolder" : "archive.chooseDestination")}
        value={destination}
        beside={null}
        besideLabel={t(action === "create" ? "create.besideEach" : "start.besideEach")}
        onchange={(value) => (destination = value)}
      />
    {/if}
    <div class="add">
      {#if action === "create"}
        <Button disabled={picking} label={t("create.addFolder")} onclick={() => choose(true)}>
          <Glyph name="openFolder" />
        </Button>
      {/if}
      <Button disabled={picking} onclick={() => choose()}>
        {t(action === "create" ? "create.addFiles" : "create.addArchives")}
      </Button>
    </div>
  </div>
  {#if job || queue.finished}
    <div class="aggregate">
      <ProgressBar
        label={t("jobs.queue")}
        done={queue.fraction}
        stopped={queue.stopped && !job}
        paused={job?.paused ?? false}
      />
      <div class="info numbers" role="status">
        <span>{t("jobs.filesDone", { done: queue.finished, count: queue.total })}</span>
        {#if queue.failed}
          <span class="failed">{t("jobs.failed")} {formatNumber(queue.failed)}</span>
        {/if}
        {#if queue.cancelled}
          <span>{t("jobs.cancelled")}</span>
        {/if}
        {#if queue.remaining !== null}
          <span>≈ {formatRemaining(queue.remaining)}</span>
        {/if}
        <strong>{formatPercent(queue.fraction)}</strong>
      </div>
    </div>
  {/if}

  <div class="scroll" inert={locked}>
    {#if job}
      <div class="active">
        <strong><LongName name={job.name} /></strong>
        <span>{describeJob(job.request)}</span>
        {#if job.done !== null}<strong>{formatPercent(job.done)}</strong>{/if}
      </div>
    {/if}
    {#if queue.waiting.length}
      <ol aria-label={t("jobs.queue")}>
        {#each queue.waiting as item, i (item)}
          {const name = $derived(fileName(item.path))}
          {const request = $derived(item.request)}
          {const folder = $derived(
            "destination" in request
              ? request.destination
              : "output" in request
                ? request.output
                : null,
          )}
          <li>
            <div class="name" {@attach tooltip(() => item.path)}>
              <LongName {name} />
              <small>
                {t(jobLabel(request), { count: entryCount(request) })}{#if "options" in request}
                  · {app.format(request.options.format)?.name}{/if}
                {#if folder}
                  → <bdi>{folder}</bdi>{/if}
              </small>
            </div>
            <Button
              look="quiet"
              label={t("settings.menuUp", { name })}
              disabled={i === 0}
              onclick={() => queue.move(i, -1)}
            >
              <Glyph name="arrowUp" />
            </Button>
            <Button
              look="quiet"
              label={t("settings.menuDown", { name })}
              disabled={i === queue.waiting.length - 1}
              onclick={() => queue.move(i, 1)}
            >
              <Glyph name="arrowDown" />
            </Button>
            <Button look="quiet" label={t("create.remove")} onclick={() => queue.remove(i)}>
              <Glyph name="close" />
            </Button>
          </li>
        {/each}
      </ol>
    {:else if !job && !queue.finished}
      <p class="empty">{t("jobs.queueEmpty")}</p>
    {/if}
    {#if queue.history.length}
      <div class="history">
        <h2>{t("jobs.history")}</h2>
        <Button look="quiet" disabled={!!job} onclick={() => queue.clearHistory()}>
          {t("jobs.historyClear")}
        </Button>
      </div>
      <div class="stats numbers">
        <span>{t("jobs.done")} {formatNumber(stats.done)}</span>
        <span>{t("jobs.failed")} {formatNumber(stats.failed)}</span>
        <span>{t("common.files", { count: stats.files })}</span>
        <span>
          {t("jobs.sizeAndTime", {
            size: formatSize(stats.bytes),
            time: formatDuration(stats.seconds),
          })}
        </span>
      </div>
      <ul aria-label={t("jobs.history")}>
        {#each queue.history as entry (entry)}
          <li>
            <div class="name">
              <LongName name={entry.name} />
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
            {#if entry.output}
              <Button
                look="quiet"
                label={t("jobs.showInFolder")}
                onclick={() => entry.output && backend.reveal(entry.output)}
              >
                <Glyph name="openFolder" />
              </Button>
            {/if}
          </li>
        {/each}
      </ul>
    {/if}
  </div>

  {#snippet doorstep()}
    {#if job}
      <Doorstep main={{ label: t("jobs.stop"), look: "plain", run: () => job.cancel() }}>
        <JobStatus {job} />
        {#snippet actions()}<JobButtons {job} onsettle={() => {}} />{/snippet}
      </Doorstep>
    {:else}
      <Doorstep
        main={{
          label: t("jobs.queueStart"),
          disabled: !queue.waiting.length || locked || picking,
          run,
        }}
      >
        <div class="after">
          <Select
            label={t("jobs.powerAfter")}
            options={Object.entries(powerActions).map(([value, key]) => ({
              value: value as Power,
              label: t(key),
            }))}
            disabled={locked}
            bind:value={power}
          />
        </div>
      </Doorstep>
    {/if}
  {/snippet}
</Frame>

<style>
  h1,
  h2 {
    font: var(--title);
    flex: 1;
  }
  .toolbar,
  .add,
  li,
  .history,
  .stats,
  .info,
  .active {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .toolbar,
  .add {
    flex-wrap: wrap;
  }
  .toolbar {
    padding: 8px var(--margin) 16px;
  }
  .toolbar :global(.select) {
    max-width: 200px;
    flex: 1 1 112px;
  }
  .add {
    margin-inline-start: auto;
  }
  .aggregate {
    margin-bottom: 8px;
  }
  .info,
  .stats {
    padding: 6px var(--margin);
    gap: 16px;
    font: var(--small);
    color: var(--ink-soft);
    flex-wrap: wrap;
  }
  .info strong {
    margin-inline-start: auto;
    font: var(--title);
    color: var(--ink);
  }
  .scroll {
    flex: 1;
    min-height: 0;
    overflow: auto;
    border-top: 1px solid var(--seam);
  }
  .empty {
    color: var(--ink-soft);
    padding: 24px var(--margin);
  }
  .active {
    position: sticky;
    top: 0;
    z-index: 1;
    padding: 12px var(--margin);
    background: var(--chosen);
  }
  .active strong:first-child,
  .name {
    flex: 1;
    min-width: 0;
  }
  li {
    padding: 8px var(--margin);
    border-bottom: 1px solid var(--seam);
    background: var(--paper);
  }
  .history {
    padding: 16px var(--margin) 0;
  }
  small {
    display: block;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font: var(--small);
    color: var(--ink-soft);
  }
  .outcome {
    width: 36%;
    font-weight: 500;
  }
  .failed {
    color: var(--safflower);
  }
  .after {
    max-width: 100%;
    min-width: 0;
  }
</style>
