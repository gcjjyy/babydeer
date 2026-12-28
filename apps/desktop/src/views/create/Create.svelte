<!--
@component
A new archive from files, or other archives made from existing ones. Whoever drags in
files and presses Enter gets a sensible archive; everything else is optional.
-->
<script lang="ts">
  import { onMount, tick } from "svelte";
  import Glyph from "$lib/components/Glyph.svelte";
  import Button from "$lib/components/Button.svelte";
  import Doorstep, { type MainAction } from "$lib/components/Doorstep.svelte";
  import FileName from "$lib/components/FileName.svelte";
  import FolderField from "$lib/components/FolderField.svelte";
  import Frame from "$lib/components/Frame.svelte";
  import Legend from "$lib/components/Legend.svelte";
  import List, { type Column } from "$lib/components/List.svelte";
  import { showContextMenu, type MenuEntry } from "$lib/components/popup.svelte";
  import Message from "$lib/components/Message.svelte";
  import Strip from "$lib/components/Strip.svelte";
  import ViewHeader from "$lib/components/ViewHeader.svelte";
  import { getApp } from "$lib/app.svelte";
  import { formatSize, formatSizeInColumn } from "$lib/i18n/format";
  import { t } from "$lib/i18n/index.svelte";
  import { mainActionOf } from "$lib/jobs/actions";
  import JobButtons from "$lib/jobs/JobButtons.svelte";
  import JobStatus from "$lib/jobs/JobStatus.svelte";
  import JobStrip from "$lib/jobs/JobStrip.svelte";
  import { kindOf } from "$lib/kinds";
  import { parentFolder } from "$lib/paths";
  import { placeName } from "$lib/places";
  import { isAction, keysOf } from "$lib/shortcuts";
  import JobPanel from "../../panels/JobPanel.svelte";
  import Choices from "./Choices.svelte";
  import NameField from "./NameField.svelte";
  import PresetPanel from "./PresetPanel.svelte";
  import { CreateState, type Item } from "./state.svelte";

  interface Props {
    /** Files to compress, or archives to convert. */
    inputs: string[];
    converting?: boolean;
  }
  let { inputs, converting = false }: Props = $props();

  const app = getApp();
  // svelte-ignore state_referenced_locally (the other view is another component)
  const create = new CreateState(app, converting);
  const { runner, list } = create;

  let name: HTMLInputElement | undefined = $state();
  let saving = $state(false);
  /** How many of the files being dragged over the window can be added; null if there are none. */
  let dragged: number | null = $state(null);

  const job = $derived(runner.job);
  let composing = $state(false);
  let mailFailed = $state(false);

  async function composeMail() {
    if (composing) return;
    const result = job?.result;
    composing = true;
    mailFailed = false;
    try {
      await app.backend.composeMail();
    } catch {
      if (result === job?.result) mailFailed = true;
    } finally {
      composing = false;
    }
  }

  onMount(async () => {
    await create.add(inputs);
    await tick();
    // Enter compresses at once, and typing gives the archive another name.
    if (document.activeElement !== document.body) return;
    name?.focus();
    name?.select();
  });

  $effect(() =>
    app.backend.onDrop(({ phase, paths }) => {
      if (phase === "drop") void create.add(paths);
      if (phase === "leave" || phase === "drop") dragged = null;
      else if (paths.length > 0) dragged = create.count(paths);
    }),
  );

  const main = $derived.by((): MainAction => {
    const done = job && mainActionOf(job, app.backend);
    if (done) return done;
    const label = t(converting ? "create.convert" : "create.compress");
    return { label, run: start, disabled: !create.ready };
  });

  async function start() {
    mailFailed = false;
    saving = false;
    const result = await create.start();
    if (result?.outcome === "cancelled") runner.settle();
  }

  async function startElsewhere() {
    const path = await app.chooseFolder(t("create.chooseFolder"), null);
    if (!path) return;
    create.destination = { kind: "folder", path };
    await start();
  }

  async function chooseFiles() {
    const title = t(converting ? "create.addArchives" : "create.addFiles");
    void create.add(await app.backend.chooseFiles({ title, multiple: true, archives: converting }));
  }

  async function chooseFolder() {
    const path = await app.backend.chooseFolder({ title: t("create.addFolder"), start: null });
    if (path) void create.add([path]);
  }

  const columns: Column<Item>[] = $derived([
    { id: "name", label: t("create.name"), width: 140, priority: 0, cell: nameCell },
    { id: "size", label: t("create.size"), width: 80, priority: 1, number: true, cell: sizeCell },
    {
      id: "folder",
      label: t("create.inFolder"),
      width: 110,
      priority: 2,
      text: (item) => placeName(parentFolder(item.path)),
    },
  ]);

  const total = $derived.by(() => {
    const size = create.shares.reduce((sum, share) => sum + share.size, 0);
    const files = create.shares.reduce((sum, share) => sum + share.files, 0);
    return `${t("common.files", { count: files })}, ${formatSize(size)}`;
  });

  function rowMenu(): MenuEntry[] {
    const [item] = list.selection;
    if (!item) return [];
    return [
      {
        label: t("create.remove"),
        keys: keysOf("remove"),
        action: () => create.removeSelected(),
      },
      { label: t("jobs.showInFolder"), action: () => void app.backend.reveal(item.path) },
    ];
  }
</script>

{#snippet panel()}
  {#if saving}
    <PresetPanel {create} onclose={() => (saving = false)} />
  {:else}
    <JobPanel {runner} retry={start} elsewhere={startElsewhere} />
  {/if}
{/snippet}

<Frame onsubmit={start} panel={saving || job?.question || runner.trouble ? panel : undefined}>
  {#snippet header()}<ViewHeader
      title={create.title}
      note={job ? undefined : total}
      onback={() => app.back()}
    />{/snippet}

  {#snippet strip()}
    {#if job}
      <JobStrip {job} />
    {:else}
      <Strip shares={create.shares} />
      <Legend shares={create.shares} />
    {/if}
  {/snippet}

  <div class="content" inert={runner.running}>
    <!-- svelte-ignore a11y_no_static_element_interactions (Delete does the same as the button) -->
    <div
      class={["files", { dropping: dragged }]}
      style:--rows={Math.min(Math.max(create.items.length, 1), 4)}
      onkeydown={(event) => {
        if (isAction(event, "remove") && !event.defaultPrevented) create.removeSelected();
      }}
    >
      <div class="tools">
        {#if dragged === null}
          <Button look="quiet" onclick={chooseFiles}>
            <Glyph name="addFile" />{t(converting ? "create.addArchives" : "create.addFiles")}
          </Button>
          {#if !converting}
            <Button look="quiet" onclick={chooseFolder}>
              <Glyph name="addFolder" />{t("create.addFolder")}
            </Button>
          {/if}
          <Button look="quiet" disabled={list.count === 0} onclick={() => create.removeSelected()}>
            {t("create.remove")}
          </Button>
        {:else}
          <p role="status">
            {dragged === 0 ? t("create.dropNothing") : t("create.drop", { count: dragged })}
          </p>
        {/if}
      </div>
      <List
        label={t(converting ? "create.archives" : "create.files")}
        {list}
        {columns}
        nameOf={(item) => item.name}
        onmenu={(event, below) =>
          showContextMenu(event, rowMenu(), { label: t("archive.actions"), below })}
      >
        {#snippet empty()}
          <Message
            title={t(converting ? "create.emptyConvert" : "create.empty")}
            text={t(converting ? "create.emptyConvertHint" : "create.emptyHint")}
          />
        {/snippet}
      </List>
    </div>
    <div class="how"><Choices {create} onsavepreset={() => (saving = true)} /></div>
  </div>

  {#snippet doorstep()}
    <Doorstep {main} submit={!job || !mainActionOf(job, app.backend)}>
      {#if job}
        {#if mailFailed}
          <span role="alert">{t("create.mailFailed")}</span>
        {:else}
          <JobStatus {job} />
        {/if}
      {:else}
        {#if !create.several}
          <NameField {create} bind:input={name} />
        {:else}
          <p class="makes">
            {converting
              ? t("create.convertsTo", { count: create.items.length, format: create.format.name })
              : t("create.makes", { count: create.items.length })}
          </p>
        {/if}
        <FolderField
          label={t("create.folder")}
          title={t("create.chooseFolder")}
          value={create.destination}
          beside={create.beside}
          besideLabel={t(
            converting
              ? "create.besideArchives"
              : create.each
                ? "create.besideEach"
                : "create.besideFiles",
          )}
          onchange={(destination) => (create.destination = destination)}
        />
      {/if}
      {#snippet actions()}
        {#if job?.result?.outcome === "done" && job.result.outputs.length > 0 && job.result.outputs.length <= 32}
          <Button
            look="quiet"
            label={t("common.composeMail")}
            onclick={composeMail}
            disabled={composing}
          >
            <Glyph name="mail" />
          </Button>
        {/if}
        {#if job}<JobButtons {job} onsettle={() => runner.settle()} />{/if}
      {/snippet}
    </Doorstep>
  {/snippet}
</Frame>

{#snippet nameCell(item: Item)}
  <FileName
    name={item.name}
    folder={create.infos.get(item.path)?.folder ?? false}
    kind={kindOf(item.name)}
    hint={item.path}
  />
{/snippet}

{#snippet sizeCell(item: Item)}
  {const info = $derived(create.infos.get(item.path))}
  {#if info}
    {formatSizeInColumn(info.size)}
  {:else}
    <span class="late">{t("create.counting")}</span>
  {/if}
{/snippet}

<style>
  .content {
    display: grid;
    flex: 1;
    grid-template-columns: minmax(280px, 2fr) minmax(0, 3fr);
    min-height: 0;
    transition: opacity var(--quick);
  }

  .content[inert] {
    opacity: 0.6;
  }

  .files {
    position: relative;
    display: flex;
    flex-direction: column;
    min-height: 0;
  }

  .dropping::after {
    content: "";
    position: absolute;
    inset: 0;
    border: 2px solid var(--forest);
    border-radius: var(--round-large);
    pointer-events: none;
  }

  .tools {
    display: flex;
    flex: none;
    flex-wrap: wrap;
    align-items: center;
    min-height: 40px;
    padding: 4px calc(var(--margin) - 12px);
  }

  .tools p {
    padding-inline: 12px;
    font-weight: 600;
    color: var(--forest);
  }

  .how {
    overflow-y: auto;
    margin-inline: 4px 12px;
    border-radius: var(--round-large) var(--round-large) 0 0;
    background: var(--mist);
  }

  .late {
    color: var(--ink-soft);
  }

  .makes {
    margin-inline-end: 16px;
    font-weight: 600;
  }

  @media (max-width: 759px) {
    .content {
      display: block;
      overflow-y: auto;
    }

    .files {
      height: calc(var(--rows) * var(--row) + 76px);
    }

    .how {
      margin-inline-start: 12px;
      overflow: visible;
    }
  }
</style>
