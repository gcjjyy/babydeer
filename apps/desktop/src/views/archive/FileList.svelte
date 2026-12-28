<!--
@component
The files of the current folder or the results of a search, in rows or as thumbnails.
-->
<script lang="ts">
  import Glyph from "$lib/components/Glyph.svelte";
  import type { Row } from "$lib/api/types";
  import Button from "$lib/components/Button.svelte";
  import FileName from "$lib/components/FileName.svelte";
  import List, { type Column as ListColumn } from "$lib/components/List.svelte";
  import { showContextMenu, type MenuEntry } from "$lib/components/popup.svelte";
  import LongName from "$lib/components/LongName.svelte";
  import Message from "$lib/components/Message.svelte";
  import Tiles from "$lib/components/Tiles.svelte";
  import { ifCutOff, tooltip } from "$lib/components/tips.svelte";
  import { formatDate, formatSizeInColumn } from "$lib/i18n/format";
  import { t } from "$lib/i18n/index.svelte";
  import { parentFolder } from "$lib/paths";
  import { preferences } from "$lib/preferences.svelte";
  import { folderMenu, rowMenu } from "./menus";
  import type { Column } from "./order";
  import { resize } from "./pictures";
  import RenameField from "./RenameField.svelte";
  import type { ArchiveState } from "./state.svelte";
  import Thumbnail from "./Thumbnail.svelte";

  interface Props {
    archive: ArchiveState;
    element?: HTMLElement | undefined;
  }
  let { archive, element = $bindable() }: Props = $props();

  const { list } = $derived(archive);

  /** Columns that are there only if somebody wants them. */
  const OPTIONAL = ["method", "checksum"] as const;

  const columns = $derived.by(() => {
    const all: (ListColumn<Row> & { id: Column })[] = [
      { id: "name", label: t("archive.name"), width: 240, priority: 0, cell: name },
      { id: "folder", label: t("archive.folder"), width: 180, priority: 2, cell: folder },
      {
        id: "size",
        label: t("archive.size"),
        width: 72,
        priority: 1,
        number: true,
        text: (row) => formatSizeInColumn(row.size),
      },
      {
        id: "packedSize",
        label: t("archive.packedSize"),
        width: 80,
        priority: 5,
        number: true,
        text: (row) => formatSizeInColumn(row.packedSize),
      },
      {
        id: "modified",
        label: t("archive.modified"),
        width: 152,
        priority: 4,
        text: (row) => formatDate(row.modified),
      },
      {
        id: "kind",
        label: t("archive.kind"),
        width: 80,
        priority: 6,
        text: (row) => t(row.folder ? "kinds.folder" : `kinds.${row.kind}`, { count: 1 }),
      },
      {
        id: "method",
        label: t("archive.method"),
        width: 88,
        priority: 3,
        text: (row) => row.method ?? "",
      },
      {
        id: "checksum",
        label: t("archive.checksum"),
        width: 80,
        priority: 3,
        text: (row) => row.checksum ?? "",
      },
    ];
    return all.filter(({ id }) => {
      if (id === "folder") return archive.searching;
      // Solid archives do not know how small a single file has become.
      if (id === "packedSize") return list.items.some((row) => row.packedSize !== null);
      return !(OPTIONAL as readonly string[]).includes(id) || preferences.columns.includes(id);
    });
  });

  /** What rows and tiles have in common. */
  const common = $derived({
    label: t("archive.files"),
    list,
    nameOf: (row: Row) => row.name,
    onopen: (row: Row) => void archive.openRow(row),
    onmenu: (event: MouseEvent | KeyboardEvent, below: Element | null) => {
      showContextMenu(event, below ? rowMenu(archive) : folderMenu(archive), {
        label: t("archive.actions"),
        below: below ?? element,
      });
    },
    ondrag: () => void archive.dragOut(),
    empty,
    busy: archive.loading,
  });

  /** Folders take what is dropped on them. */
  function dropTarget(row: Row) {
    if (!row.folder) return {};
    return { "data-drop": row.path, "data-target": archive.drag?.folder === row.path };
  }

  function columnMenu(): MenuEntry[] {
    return OPTIONAL.map((id) => ({
      label: t(`archive.${id}`),
      checked: preferences.columns.includes(id),
      action: () => preferences.toggleColumn(id),
    }));
  }
</script>

<!-- svelte-ignore a11y_no_static_element_interactions (only notices that something is done) -->
<div
  class="list"
  onpointerdown={() => archive.settle()}
  onkeydown={({ key }) => {
    // Tab may lead to the button next to the result.
    if (!["Tab", "Shift", "Control", "Alt", "Meta"].includes(key)) archive.settle();
  }}
>
  {#if archive.asPictures && archive.hasPictures}
    <Tiles
      {...common}
      size={preferences.pictures}
      onresize={(step) => (preferences.pictures = resize(preferences.pictures, step))}
      {picture}
      name={caption}
      tileAttributes={dropTarget}
      bind:element
    />
  {:else}
    <List
      {...common}
      {columns}
      sort={archive.sort}
      onsort={(column) => archive.sortBy(column as Column)}
      onheadermenu={(event, below) => {
        showContextMenu(event, columnMenu(), { label: t("archive.columns"), below });
      }}
      rowAttributes={dropTarget}
      bind:element
    />
  {/if}
</div>

{#snippet name(row: Row)}
  {#if archive.renaming === row}
    <RenameField {archive} {row} ondone={() => element?.focus()} />
  {:else}
    <FileName
      name={row.name}
      folder={row.folder}
      kind={row.kind}
      linkTarget={row.linkTarget}
      locked={row.encrypted && !archive.unlocked}
    />
  {/if}
{/snippet}

{#snippet picture(row: Row)}
  <!-- The picture before is not that of another file. -->
  {#key row.path}<Thumbnail {archive} {row} />{/key}
{/snippet}

{#snippet caption(row: Row)}
  {#if archive.renaming === row}
    <RenameField {archive} {row} below ondone={() => element?.focus()} />
  {:else}
    <span class="caption" {@attach tooltip((element) => ifCutOff(element))}>
      <LongName name={row.name} />
      {#if row.encrypted && !archive.unlocked}
        <Glyph name="lock" size={12} aria-label={t("common.encrypted")} />
      {/if}
    </span>
  {/if}
{/snippet}

{#snippet folder(row: Row)}
  <bdi>{parentFolder(row.path) || archive.name}</bdi>
{/snippet}

{#snippet empty()}
  {#if archive.loading}
    <!-- Nothing: it takes only a moment. -->
  {:else if archive.searching}
    <Message title={t("archive.nothingFound")} text={t("archive.nothingFoundHint")}>
      <Button onclick={() => archive.leave()}>{t("archive.showAll")}</Button>
    </Message>
  {:else}
    <Message
      title={t(archive.archive?.files === 0 ? "archive.emptyArchive" : "archive.emptyFolder")}
      text={archive.canEdit ? t("archive.emptyHint") : undefined}
    >
      <!-- In an empty archive this is the main button already. -->
      {#if archive.canEdit && archive.archive?.files !== 0}
        <Button onclick={() => archive.addFiles()}>{t("archive.addFiles")}</Button>
      {/if}
    </Message>
  {/if}
{/snippet}

<style>
  .list {
    display: flex;
    flex: 1;
    min-width: 0;
  }

  .caption {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }
</style>
