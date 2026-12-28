<!--
@component
The first thing to see: the house, into which everything can be dropped, and what
was opened lately.
-->
<script lang="ts">
  import Glyph from "$lib/components/Glyph.svelte";
  import { onMount, untrack, type Snippet } from "svelte";
  import { asProblem } from "$lib/api/problem";
  import type { Problem, Recent } from "$lib/api/types";
  import { getApp } from "$lib/app.svelte";
  import Button from "$lib/components/Button.svelte";
  import Doorstep from "$lib/components/Doorstep.svelte";
  import FileName from "$lib/components/FileName.svelte";
  import Frame from "$lib/components/Frame.svelte";
  import House from "$lib/components/House.svelte";
  import Panel from "$lib/components/Panel.svelte";
  import { tooltip } from "$lib/components/tips.svelte";
  import { formatDay } from "$lib/i18n/format";
  import { t } from "$lib/i18n/index.svelte";
  import { mainActionOf } from "$lib/jobs/actions";
  import JobButtons from "$lib/jobs/JobButtons.svelte";
  import JobStatus from "$lib/jobs/JobStatus.svelte";
  import JobStrip from "$lib/jobs/JobStrip.svelte";
  import { extractAll } from "$lib/jobs/requests";
  import { JobRunner } from "$lib/jobs/runner.svelte";
  import { fileName } from "$lib/paths";
  import type { Destination } from "$lib/places";
  import { keysOf } from "$lib/shortcuts";
  import JobPanel from "../../panels/JobPanel.svelte";
  import ProblemPanel from "../../panels/ProblemPanel.svelte";
  import ArchivesPanel from "./ArchivesPanel.svelte";

  interface Props {
    updates: Snippet;
    /** Several archives that were opened at once. */
    archives?: string[] | undefined;
    /** The shell asked for a destination before extracting. */
    extractTo?: string[] | undefined;
  }
  let { archives: several = [], extractTo, updates }: Props = $props();

  const app = getApp();
  /** Extracts archives that nobody wants to look at. */
  const runner = new JobRunner(app.backend);

  let problem: Problem | null = $state.raw(null);
  let recent: Recent[] = $state.raw([]);
  /** Files being dragged over the window. */
  let dragged: string[] | null = $state.raw(null);
  /** Archives and other files that were dropped together. */
  let mixed: string[] | null = $state.raw(null);
  /** Archives nobody has decided about yet. */
  let undecided: string[] = $state.raw(untrack(() => several));

  const archives = $derived((mixed ?? []).filter((path) => app.isArchive(path)));
  const job = $derived(runner.job);

  onMount(() => {
    // The native folder picker needs a mounted window. A cancelled picker
    // must never fall back to the usual destination.
    if (!extractTo?.length) return;
    void extractElsewhere(extractTo, true);
  });

  $effect(() => {
    void app.backend.recent().then((list) => (recent = list));
  });

  $effect(() =>
    app.backend.onDrop(({ phase, paths }) => {
      if (phase === "leave") dragged = null;
      else if (phase === "drop") {
        const dropped = paths.length > 0 ? paths : (dragged ?? []);
        dragged = null;
        drop(dropped);
      } else if (paths.length > 0) dragged = paths;
    }),
  );

  function drop(paths: string[]) {
    const count = paths.filter((path) => app.isArchive(path)).length;
    if (count === 0) app.follow({ kind: "create", inputs: paths });
    else if (count === paths.length) app.openArchives(paths);
    else mixed = paths;
  }

  async function extract(archives: string[], destination: Destination) {
    undecided = [];
    const { settings } = app;
    const name = archives.length === 1 ? fileName(archives[0]!) : t("common.appName");
    await runner.run(extractAll(settings, archives, destination), name);
  }

  async function extractElsewhere(archives: string[], fromShell = false) {
    const view = app.view;
    try {
      const path = await app.chooseFolder(t("archive.chooseDestination"), null);
      if (app.view !== view) return;
      if (path) await extract(archives, { kind: "folder", path });
      else if (fromShell) app.back();
    } catch (error) {
      problem = asProblem(error);
    }
  }

  /** The archives of the last job. */
  const again = $derived(job && "archives" in job.request ? job.request.archives : []);

  /** What happens if the files are dropped now. */
  function announce(paths: string[]): string {
    const count = paths.length;
    const name = fileName(paths[0] ?? "");
    if (paths.every((path) => app.isArchive(path))) {
      return count === 1 ? t("start.openOne", { name }) : t("start.openMany", { count });
    }
    if (paths.some((path) => app.isArchive(path))) return t("start.bothQuestion");
    return count === 1 ? t("start.compressOne", { name }) : t("start.compressMany", { count });
  }
</script>

{#snippet jobPanel()}
  {#if problem}
    <ProblemPanel {problem} onclose={() => (problem = null)} />
  {:else}
    <JobPanel
      {runner}
      retry={() => job && runner.run(job.request, job.name)}
      elsewhere={() => extractElsewhere(again)}
    />
  {/if}
{/snippet}

{#snippet archivesPanel()}
  <ArchivesPanel
    paths={undecided}
    onextract={(destination) => extract(undecided, destination)}
    onclose={() => (undecided = [])}
  />
{/snippet}

{#snippet jobStrip()}{#if job}<JobStrip {job} />{/if}{/snippet}

{#snippet jobDoorstep()}
  {#if job}
    <Doorstep main={mainActionOf(job, app.backend)}>
      <JobStatus {job} />
      {#snippet actions()}<JobButtons {job} onsettle={() => runner.settle()} />{/snippet}
    </Doorstep>
  {/if}
{/snippet}

{#snippet question()}
  {const paths = $derived(mixed ?? [])}
  <Panel
    title={t("start.bothQuestion")}
    main={{
      label: t("start.openMany", { count: archives.length }),
      run: () => app.openArchives(archives),
    }}
    closeLabel={t("common.cancel")}
    closeAs="cross"
    onclose={() => (mixed = null)}
  >
    <p>{t("start.bothHint", { count: paths.length, archives: archives.length })}</p>
    {#snippet actions()}
      <Button onclick={() => app.show({ name: "create", inputs: paths })}>
        {t("start.compressMany", { count: paths.length })}
      </Button>
    {/snippet}
  </Panel>
{/snippet}

<Frame
  strip={job ? jobStrip : undefined}
  doorstep={job ? jobDoorstep : undefined}
  panel={problem || job?.question || runner.trouble
    ? jobPanel
    : undecided.length > 0
      ? archivesPanel
      : mixed
        ? question
        : undefined}
>
  <div class={["start", { dragging: dragged }]}>
    <div class="picture"><House lit={dragged !== null} /></div>
    <div class="side">
      <div class="settings">
        <Button look="quiet" disabled={runner.running} onclick={() => app.show({ name: "queue" })}>
          <Glyph name="queue" />{t("jobs.queue")}
          {#if app.queue.waiting.length}
            ({app.queue.waiting.length}){/if}
        </Button>
        <Button
          look="quiet"
          label={t("common.settings")}
          keys={keysOf("settings")}
          disabled={runner.running}
          onclick={() => app.show({ name: "settings", page: null })}
        >
          <Glyph name="settings" />
        </Button>
      </div>
      <h1 aria-live="polite">{dragged ? announce(dragged) : t("start.welcome")}</h1>
      <div class="buttons">
        <Button large look="main" onclick={() => app.chooseArchive()}>
          {t("common.openArchive")}
        </Button>
        <Button large onclick={() => app.chooseFilesToCompress()}>
          {t("common.compressFiles")}
        </Button>
      </div>
      {#if !runner.running && !undecided.length && !extractTo && !mixed}{@render updates()}{/if}
      {#if recent.length > 0}
        <section>
          <h2>{t("start.recent")}</h2>
          <ul>
            {#each recent as { path, name, openedAt, exists } (path)}
              <li>
                <button
                  type="button"
                  disabled={!exists}
                  onclick={() => app.openArchive(path)}
                  {@attach tooltip(() => path)}
                >
                  <FileName {name} kind="archive" />
                  <span class="when">{exists ? formatDay(openedAt) : t("start.missing")}</span>
                </button>
              </li>
            {/each}
          </ul>
        </section>
      {/if}
    </div>
  </div>
</Frame>

<style>
  .start {
    display: grid;
    flex: 1;
    grid-template-columns: 45% minmax(0, 1fr);
    min-height: 0;
  }

  .picture {
    display: flex;
    background: var(--sky);
    overflow: hidden;
  }

  .side {
    position: relative;
    display: flex;
    flex-direction: column;
    justify-content: center;
    min-height: 0;
    gap: 24px;
    padding: 48px clamp(24px, 5vw, 64px) 24px;
  }

  .settings {
    display: flex;
    gap: 4px;
    position: absolute;
    inset-block-start: 8px;
    inset-inline-end: 8px;
  }

  /* Always as high as two lines, so that nothing jumps when the text changes. */
  h1 {
    display: grid;
    align-content: end;
    min-height: 64px;
    max-width: 440px;
    font: var(--question);
    letter-spacing: -0.01em;
    overflow-wrap: anywhere;
    text-wrap: balance;
  }

  /* While something is dragged, only the sentence matters. */
  .buttons,
  section {
    transition: opacity var(--quick);
  }

  .dragging .buttons,
  .dragging section {
    opacity: 0.4;
  }

  .buttons {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }

  section {
    display: flex;
    flex-direction: column;
    min-height: 0;
    max-width: 440px;
  }

  h2 {
    margin-bottom: 4px;
    font: inherit;
    font-weight: 600;
  }

  ul {
    margin-inline: -8px;
    overflow-y: auto;
  }

  li button {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 16px;
    width: 100%;
    height: var(--row);
    padding-inline: 8px;
    border-radius: var(--round);
  }

  li button:hover:not(:disabled) {
    background: var(--hover);
  }

  li button:focus-visible {
    outline-offset: -2px;
  }

  li button:disabled {
    color: var(--ink-soft);
  }

  li button:disabled :global(.patch) {
    opacity: 0.4;
  }

  .when {
    flex: none;
    color: var(--ink-soft);
  }

  p {
    color: var(--ink-soft);
  }
</style>
