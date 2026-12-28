<!--
@component
Checksums of files or entries, one row each. A pasted value is looked for among
them, and a list of checksums is checked.
-->
<script lang="ts">
  import Glyph from "$lib/components/Glyph.svelte";
  import { ALGORITHMS, type Algorithm } from "$lib/api/types";
  import { getApp } from "$lib/app.svelte";
  import { algorithmName, digitsOf } from "$lib/checksums";
  import Button from "$lib/components/Button.svelte";
  import Doorstep, { type MainAction } from "$lib/components/Doorstep.svelte";
  import Field from "$lib/components/Field.svelte";
  import FileName from "$lib/components/FileName.svelte";
  import Frame from "$lib/components/Frame.svelte";
  import List, { type Column } from "$lib/components/List.svelte";
  import { menuButton, showContextMenu, type MenuEntry } from "$lib/components/popup.svelte";
  import Message from "$lib/components/Message.svelte";
  import ViewHeader from "$lib/components/ViewHeader.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import { mainActionOf } from "$lib/jobs/actions";
  import JobButtons from "$lib/jobs/JobButtons.svelte";
  import JobStatus from "$lib/jobs/JobStatus.svelte";
  import JobStrip from "$lib/jobs/JobStrip.svelte";
  import { kindOf } from "$lib/kinds";
  import { GAP } from "$lib/list/columns";
  import JobPanel from "../../panels/JobPanel.svelte";
  import HashValue from "./HashValue.svelte";
  import { HashState, type HashRow, type HashSource } from "./state.svelte";

  interface Props {
    source: HashSource;
  }
  let { source }: Props = $props();

  const app = getApp();
  const hashes = new HashState(app);
  const { runner, list } = hashes;
  // svelte-ignore state_referenced_locally (another source gets another view)
  void hashes.show(source);

  let width = $state(0);
  let element: HTMLElement | undefined = $state();
  let copied = $state(false);

  /** The widest digits a system has in the small monospaced font, in pixels. */
  const DIGIT = 7.45;
  const NARROWEST = 100;

  /** What the values may take without squeezing the names. */
  const columns = $derived.by((): Column<HashRow>[] => {
    const name: Column<HashRow> = {
      id: "name",
      label: t("hash.file"),
      width: 180,
      priority: 0,
      cell: nameCell,
    };
    if (hashes.verifying) {
      const result = { id: "result", label: t("hash.result"), width: 200, priority: 1 };
      return [name, { ...result, cell: verdictCell }];
    }
    const { algorithms } = hashes;
    const room = Math.max(0, width - 32 - 220) / algorithms.length - GAP;
    return [
      name,
      ...algorithms.map((algorithm, i): Column<HashRow> => ({
        id: algorithm,
        label: algorithmName(algorithm),
        width: Math.max(NARROWEST, Math.min(room, Math.ceil(digitsOf(algorithm) * DIGIT) + 8)),
        priority: 1 + i,
        cell: valueCell,
      })),
    ];
  });

  const done = $derived(runner.job !== null && !runner.running && list.length > 0);

  const main = $derived.by((): MainAction | undefined => {
    if (runner.job?.running) return mainActionOf(runner.job, app.backend);
    if (hashes.verifying || list.length === 0) return undefined;
    return { label: t(copied ? "hash.copied" : "hash.copyAll"), run: copyAll };
  });

  async function copyAll() {
    await hashes.copyAll();
    copied = true;
    setTimeout(() => (copied = false), 2000);
  }

  function algorithmMenu(): MenuEntry[] {
    return ALGORITHMS.map((algorithm) => ({
      label: algorithmName(algorithm),
      note: t(`hash.algorithm_${algorithm}`),
      checked: hashes.algorithms.includes(algorithm),
      action: () => hashes.toggle(algorithm),
    }));
  }

  function rowMenu(): MenuEntry[] {
    const [row] = list.selection;
    if (!row) return [];
    const kinds = hashes.algorithms.filter((algorithm) => row.values[algorithm]);
    const onDisk = "files" in source;
    return [
      ...kinds.map((algorithm) => ({
        label: t("hash.copyValue", { algorithm: algorithmName(algorithm) }),
        action: () => void hashes.copy(row, algorithm),
      })),
      ...(onDisk
        ? ([
            "line",
            { label: t("jobs.showInFolder"), action: () => void app.backend.reveal(row.path) },
          ] satisfies MenuEntry[])
        : []),
    ];
  }

  $effect(() =>
    app.backend.onDrop(({ phase, paths }) => {
      if (phase === "drop") void hashes.show({ files: paths });
    }),
  );

  // The keyboard belongs to the list as soon as there is one.
  $effect(() => {
    if (done && document.activeElement === document.body) element?.focus({ preventScroll: true });
  });
</script>

{#snippet panel()}<JobPanel {runner} />{/snippet}

<Frame panel={runner.job?.question || (runner.trouble && !hashes.verifying) ? panel : undefined}>
  {#snippet header()}
    <ViewHeader title={hashes.title} onback={() => app.back()}>
      {#if !hashes.verifying}
        <Button look="quiet" {@attach menuButton(algorithmMenu, { align: "end" })}>
          {t("hash.algorithms")}<Glyph name="chevronDown" />
        </Button>
      {/if}
    </ViewHeader>
  {/snippet}

  {#snippet strip()}{#if runner.job}<JobStrip job={runner.job} />{/if}{/snippet}

  {#if hashes.empty}
    <Message title={t("hash.empty")} text={t("hash.emptyHint")} />
  {:else}
    {#if !hashes.verifying}
      <div class="compare">
        <Field
          label={t("hash.compare")}
          placeholder={t("hash.comparePlaceholder")}
          value={hashes.query}
          oninput={(event) => hashes.compare(event.currentTarget.value)}
        />
        <p role="status">
          {#if hashes.query.trim() !== ""}
            {#if !hashes.pasted}
              {t("hash.notChecksum")}
            {:else if hashes.match}
              <Glyph name="check" />
              {list.length === 1 ? t("hash.sameOne") : t("hash.same", { name: hashes.match.name })}
            {:else if done}
              <Glyph name="close" class="none" />{t("hash.none")}
            {/if}
          {/if}
        </p>
      </div>
    {/if}
    <div class="content" bind:clientWidth={width}>
      <List
        label={t("hash.files")}
        {list}
        {columns}
        nameOf={(row) => row.name}
        busy={runner.running}
        onopen={(row) => void hashes.copy(row, hashes.algorithms[0]!)}
        onmenu={(event, below) =>
          showContextMenu(event, rowMenu(), { label: t("archive.actions"), below })}
        bind:element
      />
    </div>
  {/if}

  {#snippet doorstep()}
    <Doorstep {main}>
      {#if runner.job}<JobStatus job={runner.job} />{/if}
      {#snippet actions()}
        {#if runner.job?.running}
          <JobButtons job={runner.job} onsettle={() => runner.settle()} />
        {/if}
      {/snippet}
    </Doorstep>
  {/snippet}
</Frame>

{#snippet nameCell(row: HashRow)}
  <span class="name">
    <FileName name={row.name} kind={kindOf(row.name)} hint={row.path} />
    {#if hashes.matches(row)}<strong>
        <Glyph name="check" size={14} />{t("hash.matches")}
      </strong>{/if}
  </span>
{/snippet}

{#snippet verdictCell(row: HashRow)}
  <span class={["verdict", { wrong: row.verdict !== "unchanged" }]}>
    {#if row.verdict === "unchanged"}
      <Glyph name="check" />
    {:else if row.verdict === "different"}
      <Glyph name="close" />
    {:else}
      <Glyph name="help" />
    {/if}
    {t(`hash.${row.verdict ?? "missing"}`)}
  </span>
{/snippet}

{#snippet valueCell(row: HashRow, id: string)}
  {const algorithm = $derived(id as Algorithm)}
  <HashValue
    value={row.values[algorithm]}
    label={t("hash.copyValue", { algorithm: algorithmName(algorithm) })}
    matching={row.values[algorithm] === hashes.pasted?.value}
    oncopy={() => hashes.copy(row, algorithm)}
  />
{/snippet}

<style>
  .compare {
    display: grid;
    flex: none;
    grid-template-columns: minmax(0, 560px) minmax(0, 1fr);
    align-items: end;
    gap: 16px;
    padding: 8px var(--margin) 12px;
  }

  p {
    display: flex;
    align-items: center;
    gap: 6px;
    min-height: var(--row);
    font-weight: 600;
  }

  p :global(svg) {
    color: var(--indigo);
  }

  p :global(.none) {
    color: var(--safflower);
  }

  .content {
    display: flex;
    flex: 1;
    min-height: 0;
    border-top: 1px solid var(--seam);
  }

  .name {
    display: flex;
    align-items: center;
    gap: 12px;
    min-width: 0;
  }

  strong,
  .verdict {
    display: flex;
    flex: none;
    align-items: center;
    gap: 6px;
    font-weight: 600;
  }

  strong {
    color: var(--indigo);
  }

  .verdict {
    color: var(--ink);
    font-weight: 400;
  }

  .wrong {
    color: var(--safflower);
    font-weight: 600;
  }

  @media (max-width: 759px) {
    .compare {
      grid-template-columns: minmax(0, 1fr);
      gap: 0;
    }
  }
</style>
