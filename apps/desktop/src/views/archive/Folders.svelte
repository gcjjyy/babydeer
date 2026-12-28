<!--
@component
All folders of the archive as a tree, at the left of the files.
-->
<script lang="ts">
  import Glyph from "$lib/components/Glyph.svelte";
  import { onMount } from "svelte";
  import { getApp } from "$lib/app.svelte";
  import LongName from "$lib/components/LongName.svelte";
  import { ifCutOff, tooltip } from "$lib/components/tips.svelte";
  import { language, t } from "$lib/i18n/index.svelte";
  import { FolderTree } from "$lib/list/tree.svelte";
  import { matches, typedLetter, Typeahead } from "$lib/list/typeahead";
  import { scrollToRow, stepTo, visibleRows } from "$lib/list/viewport";
  import { parentFolder } from "$lib/paths";
  import type { ArchiveState } from "./state.svelte";

  interface Props {
    archive: ArchiveState;
    /** The user wants to go on in the list. */
    ondone: () => void;
  }
  let { archive, ondone }: Props = $props();

  const { backend } = getApp();

  const ROW = 28;
  const PADDING = 6;
  const INDENT = 12;
  /** From here on, the names need the room more than the indentation does. */
  const DEEPEST = 9;
  /** Milliseconds without a key press before the list follows the keyboard. */
  const PAUSE = 150;

  const id = $props.id();
  const typeahead = new Typeahead();
  // svelte-ignore state_referenced_locally (another archive gets another view)
  const tree = new FolderTree(archive.name);

  /** The folder the keyboard is at. */
  // svelte-ignore state_referenced_locally (follows the archive in an effect)
  let current = $state(archive.folder);
  let element: HTMLElement;
  let scrollTop = $state(0);
  let height = $state(0);
  let pause: ReturnType<typeof setTimeout> | undefined;

  const rows = $derived(tree.rows);
  const position = $derived(rows.findIndex(({ path }) => path === current));
  const visible = $derived(visibleRows(scrollTop, height, ROW, rows.length));

  onMount(() => () => clearTimeout(pause));

  $effect(() => {
    const { id } = archive.archive!;
    const { compare } = new Intl.Collator(language(), { numeric: true });
    void tree.show(async (folder) => {
      const folders = await backend.folders(id, folder).catch(() => []);
      return folders.sort((a, b) => compare(a.name, b.name));
    });
  });

  $effect(() => {
    current = archive.folder;
    void tree.reveal(archive.folder);
  });

  $effect(() => {
    if (position < 0 || height === 0) return;
    element.scrollTop = scrollToRow(position, element.scrollTop, height - 2 * PADDING, ROW);
  });

  function open(path: string) {
    clearTimeout(pause);
    current = path;
    if (path !== archive.folder || archive.searching) void archive.enter(path);
  }

  /** The list follows as soon as the keyboard rests. */
  function goTo(position: number) {
    const row = rows[position];
    if (!row) return;
    current = row.path;
    clearTimeout(pause);
    pause = setTimeout(() => open(row.path), PAUSE);
  }

  function toggle(path: string, unfolded: boolean) {
    if (unfolded) tree.fold(path);
    else void tree.unfold(path);
  }

  function onkeydown(event: KeyboardEvent) {
    const row = rows[position];
    if (!row || event.defaultPrevented) return;
    const rtl = getComputedStyle(element).direction === "rtl";
    const lines = Math.floor(height / ROW);
    const view = { length: rows.length, across: 1, lines, rtl };
    const target = stepTo(event.key, position, view);
    const plain = !event.ctrlKey && !event.metaKey && !event.altKey;
    const letter = typedLetter(event);

    if (plain && target !== null) {
      goTo(target);
    } else if (plain && event.key === (rtl ? "ArrowLeft" : "ArrowRight")) {
      if (row.unfolded) goTo(position + 1);
      else if (row.more) void tree.unfold(row.path);
    } else if (plain && event.key === (rtl ? "ArrowRight" : "ArrowLeft")) {
      if (row.unfolded) tree.fold(row.path);
      else goTo(rows.findIndex(({ path }) => path === parentFolder(row.path)));
    } else if (event.key === "Enter") {
      open(row.path);
      ondone();
    } else if (letter) {
      const { typed, skipCurrent } = typeahead.type(letter);
      const start = position + (skipCurrent ? 1 : 0);
      const order = [...rows.slice(start), ...rows.slice(0, start)];
      const found = order.find(({ name }) => matches(name, typed));
      if (found) goTo(rows.indexOf(found));
    } else return;
    event.preventDefault();
  }
</script>

<!-- svelte-ignore a11y_click_events_have_key_events (all of it works with keys as well) -->
<div
  class="tree"
  role="tree"
  tabindex="0"
  aria-label={t("archive.folders")}
  aria-activedescendant={position >= 0 ? `${id}-${position}` : undefined}
  style:padding-block="{PADDING}px"
  bind:this={element}
  bind:clientHeight={height}
  onscroll={() => (scrollTop = element.scrollTop)}
  {onkeydown}
>
  <div class="rows" role="presentation" style:height="{rows.length * ROW}px">
    <div role="presentation" style:translate="0 {visible.first * ROW}px">
      {#each rows.slice(visible.first, visible.first + visible.count) as row, i (row.path)}
        {const here = $derived(row.path === archive.folder && !archive.searching)}
        <!-- svelte-ignore a11y_interactive_supports_focus (the tree has the focus) -->
        <div
          role="treeitem"
          id="{id}-{visible.first + i}"
          class={["row", { current: row.path === current }]}
          aria-level={row.level}
          aria-setsize={row.siblings}
          aria-posinset={row.place}
          aria-expanded={row.more ? row.unfolded : undefined}
          aria-selected={here}
          data-drop={row.path}
          data-target={archive.drag?.folder === row.path}
          style:padding-inline-start="{4 + INDENT * Math.min(row.level - 1, DEEPEST)}px"
          onclick={() => open(row.path)}
          ondblclick={() => row.more && toggle(row.path, row.unfolded)}
          {@attach tooltip((element) => ifCutOff(element))}
        >
          <!-- svelte-ignore a11y_no_static_element_interactions (the arrow keys do the same) -->
          <span
            class={["fold", { unfolded: row.unfolded }]}
            onclick={(event) => {
              if (!row.more) return;
              event.stopPropagation();
              toggle(row.path, row.unfolded);
            }}
            ondblclick={(event) => event.stopPropagation()}
          >
            {#if row.more}<Glyph name="chevronRight" size={14} />{/if}
          </span>
          <span class="icon">
            {#if here}<Glyph name="openFolder" />{:else}<Glyph name="folder" />{/if}
          </span>
          <LongName name={row.name} />
        </div>
      {/each}
    </div>
  </div>
</div>

<style>
  .tree {
    flex: none;
    width: 208px;
    padding-inline: 6px;
    border-inline-end: 1px solid var(--seam);
    overflow: hidden auto;
    outline: none;
  }

  .rows {
    contain: strict;
  }

  .row {
    display: flex;
    align-items: center;
    height: 28px;
    padding-inline-end: 8px;
    border-radius: 4px;
    white-space: nowrap;
  }

  .row:hover {
    background: var(--hover);
  }

  .row[aria-selected="true"] {
    background: var(--chosen);
  }

  /* Something dragged over the row would land in this folder. */
  .row[data-target="true"] {
    background: var(--chosen);
    outline: 2px solid var(--indigo);
    outline-offset: -2px;
  }

  .tree:focus-visible .current {
    outline: 2px solid var(--indigo);
    outline-offset: -2px;
  }

  .fold,
  .icon {
    display: grid;
    flex: none;
    place-items: center;
    color: var(--ink-soft);
  }

  .fold {
    width: 20px;
    height: 28px;
  }

  .fold :global(svg) {
    transition: rotate var(--quick);
  }

  .fold.unfolded :global(svg) {
    rotate: 90deg;
  }

  .fold:not(.unfolded) :global(svg:dir(rtl)) {
    rotate: 180deg;
  }

  .icon {
    width: 16px;
    margin-inline-end: 8px;
  }
</style>
