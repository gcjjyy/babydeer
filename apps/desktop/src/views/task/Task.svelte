<!--
@component
A job from the right-click menu in a small window of its own. It closes itself if all
went well and nobody is looking, and grows for questions.
-->
<script lang="ts">
  import type { JobRequest } from "$lib/api/types";
  import { getApp } from "$lib/app.svelte";
  import Button from "$lib/components/Button.svelte";
  import Doorstep, { type MainAction } from "$lib/components/Doorstep.svelte";
  import Frame from "$lib/components/Frame.svelte";
  import LongName from "$lib/components/LongName.svelte";
  import { panelHeight } from "$lib/components/Panel.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import { mainActionOf } from "$lib/jobs/actions";
  import { describeJob } from "$lib/jobs/describe";
  import JobButtons from "$lib/jobs/JobButtons.svelte";
  import JobStatus from "$lib/jobs/JobStatus.svelte";
  import JobStrip from "$lib/jobs/JobStrip.svelte";
  import { moveTo } from "$lib/jobs/requests";
  import { JobRunner } from "$lib/jobs/runner.svelte";
  import { fileName } from "$lib/paths";
  import JobPanel from "../../panels/JobPanel.svelte";

  interface Props {
    request: JobRequest;
  }
  let { request }: Props = $props();

  const app = getApp();
  const { backend } = app;
  const runner = new JobRunner(backend);

  // The strip can grow when a translation or a file count needs another line.
  const HEADER = 48;
  const FOOTER = 64;
  let stripHeight = $state(84);
  /** Long enough to read the result, in milliseconds. */
  const LINGER = 1600;

  let looking = $state(false);

  const job = $derived(runner.job);

  /** What the job is about: an archive, or what a new one is called. */
  const name = $derived.by(() => {
    if (request.kind === "create") {
      return request.output && !request.each
        ? fileName(request.output)
        : t("common.files", { count: request.inputs.length });
    }
    if (!("archives" in request)) return describeJob(request);
    const names = request.archives.map(fileName);
    if (names.length === 1) return names[0]!;
    const position = names.indexOf(job?.progress?.archive ?? "") + 1;
    if (position === 0) return t("common.archives", { count: names.length });
    return t("task.severalNames", {
      name: names[position - 1]!,
      position,
      count: names.length,
    });
  });

  async function run(request: JobRequest) {
    const result = await runner.run(request, name);
    if (result?.outcome === "cancelled") close();
  }
  // svelte-ignore state_referenced_locally (another request gets another view)
  void run(request);

  async function runElsewhere() {
    const path = await app.chooseFolder(t("archive.chooseDestination"), null);
    const moved = path && moveTo(request, path);
    if (moved) await run(moved);
  }

  function close() {
    void backend.closeWindow();
  }

  // Whatever went wrong has been read.
  $effect(() => {
    if (!runner.job) close();
  });

  $effect(() => {
    const needed = panelHeight();
    void backend.setHeight(HEADER + stripHeight + Math.max(FOOTER, Math.ceil(needed)));
  });

  const done = $derived(job?.result?.outcome === "done");

  $effect(() => {
    if (!done || looking) return;
    const timer = setTimeout(close, LINGER);
    return () => clearTimeout(timer);
  });

  const main = $derived.by((): MainAction => {
    const action = job && mainActionOf(job, backend);
    return action ?? { label: t("common.close"), run: close };
  });
</script>

<svelte:document
  onpointerenter={() => (looking = true)}
  onpointermove={() => (looking = true)}
  onpointerleave={() => (looking = false)}
/>

{#snippet panel()}
  <JobPanel {runner} retry={() => run(request)} elsewhere={runElsewhere} />
{/snippet}

<Frame panel={job?.question || runner.trouble ? panel : undefined}>
  {#snippet header()}<h1><LongName {name} /></h1>{/snippet}
  {#snippet strip()}
    <div class="strip" bind:offsetHeight={stripHeight}>
      {#if job}<JobStrip {job} compact />{/if}
    </div>
  {/snippet}
  <div></div>
  {#snippet doorstep()}
    <Doorstep {main}>
      {#if job}<JobStatus {job} compact />{/if}
      {#snippet actions()}
        {#if job?.running}
          <JobButtons {job} onsettle={close} />
        {:else if job?.result?.outputs.length}
          <Button onclick={close}>{t("common.close")}</Button>
        {/if}
      {/snippet}
    </Doorstep>
  {/snippet}
</Frame>

<style>
  .strip {
    flex: none;
    min-height: 84px;
    padding-bottom: 4px;
  }

  h1 {
    display: flex;
    min-width: 0;
    padding-inline: 8px;
    font: var(--title);
  }
</style>
