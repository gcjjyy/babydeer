<!--
@component
The way from the archive to the current folder. If there is not enough room, the
middle of it moves into a menu.
-->
<script lang="ts">
  import Glyph from "./Glyph.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import { menuButton } from "./popup.svelte";
  import { ifCutOff, tooltip } from "./tips.svelte";

  interface Props {
    /** Names of what the root is in, outermost first; they are only read. */
    inside?: readonly string[] | undefined;
    /** Name of the root. */
    root: string;
    /** Current folder, "" for the root. */
    folder: string;
    onopen: (folder: string) => void;
    /** Folder under the pointer while something is dragged. */
    target?: string | null;
  }
  let { inside = [], root, folder, onopen, target = null }: Props = $props();

  const parts = $derived.by(() => {
    const names = folder ? folder.split("/") : [];
    return [
      { name: root, path: "" },
      ...names.map((name, i) => ({ name, path: names.slice(0, i + 1).join("/") })),
    ];
  });

  /** How many of the parts after the first one are in the menu. */
  let hidden = $state(0);
  let width = $state(0);

  /** Hides as many parts as necessary, measured without any hidden. */
  function fit(_parts: unknown, _width: number) {
    return (list: HTMLElement) => {
      const items = [...list.querySelectorAll<HTMLElement>("li.part")];
      const widths = items.map((item) => item.scrollWidth);
      let needed = widths.reduce((sum, w) => sum + w, 0);
      let count = 0;
      while (needed > width && count < items.length - 2) {
        // The button for the menu needs room itself, once.
        needed += count === 0 ? 40 : 0;
        needed -= widths[count + 1]!;
        count += 1;
      }
      hidden = count;
      return () => (hidden = 0);
    };
  }

  const inMenu = $derived(parts.slice(1, 1 + hidden));
</script>

{#snippet part(name: string, path: string, last: boolean)}
  <button
    type="button"
    dir="auto"
    class={{ target: target === path }}
    data-drop={path}
    aria-current={last ? "location" : undefined}
    onclick={() => onopen(path)}
    {@attach tooltip(ifCutOff)}
  >
    {name}
  </button>
  {#if !last}<Glyph name="chevronRight" size={14} class="chevron" />{/if}
{/snippet}

<nav aria-label={t("common.location")} bind:clientWidth={width}>
  <ol {@attach fit(parts, width)}>
    {#each parts as { name, path }, i (path)}
      {#if i === 1 && hidden > 0}
        <li>
          <button
            type="button"
            aria-label={t("common.foldersBetween")}
            {@attach menuButton(() =>
              inMenu.map((entry) => ({ label: entry.name, action: () => onopen(entry.path) })),
            )}
          >
            <Glyph name="more" />
          </button>
          <Glyph name="chevronRight" size={14} class="chevron" />
        </li>
      {/if}
      {#if i === 0 || i > hidden}
        <li class="part">
          {#if i === 0}
            {#each inside as name (name)}
              <bdi class="around" {@attach tooltip(ifCutOff)}>{name}</bdi>
              <Glyph name="chevronRight" size={14} class="chevron" />
            {/each}
          {/if}
          {@render part(name, path, i === parts.length - 1)}
        </li>
      {/if}
    {/each}
  </ol>
</nav>

<style>
  nav {
    flex: 1;
    min-width: 0;
  }

  ol {
    display: flex;
    align-items: center;
  }

  li {
    display: flex;
    align-items: center;
    flex: 0 1 auto;
    min-width: 0;
    color: var(--ink-soft);
  }

  button {
    max-width: 280px;
    height: 24px;
    padding-inline: 6px;
    border-radius: var(--round-small);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  /* Not at the button, whose direction is that of the name. */
  li:first-child {
    margin-inline-start: -6px;
  }

  .around {
    max-width: 200px;
    padding-inline: 6px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  button:hover {
    background: var(--hover);
    color: var(--ink);
  }

  button[aria-current] {
    color: var(--ink);
    font-weight: 600;
  }

  .target {
    background: var(--chosen);
    color: var(--ink);
    outline: 2px solid var(--forest);
    outline-offset: -2px;
  }

  nav :global(.chevron:dir(rtl)) {
    transform: scaleX(-1);
  }
</style>
