<!--
@component
How the right-click menu of the system will look, for files or for an archive.
-->
<script lang="ts">
  import type { MenuItem } from "$lib/api/types";
  import { t } from "$lib/i18n/index.svelte";

  interface Props {
    /** All items; only those that are switched on are drawn. */
    items: readonly MenuItem[];
    of: "archive" | "files";
    /** Names of presets that are in the menu. */
    presets?: readonly string[];
  }
  let { items, of, presets = [] }: Props = $props();

  const FOR_FILES: readonly MenuItem["id"][] = [
    "compress",
    "compress-zip",
    "compress-7z",
    "compress-each",
    "checksums",
  ];

  const name = $derived(t("menu.example"));

  const lines = $derived([
    ...items
      .filter(({ id, enabled }) => enabled && FOR_FILES.includes(id) === (of === "files"))
      .map(({ id }) => {
        const extension = { "compress-zip": ".zip", "compress-7z": ".7z" }[id as string] ?? "";
        return t(`menu.${id}`, { name: name + extension });
      }),
    ...presets.map((name) =>
      t(of === "files" ? "menu.compress-preset" : "menu.extract-preset", { name }),
    ),
  ]);
</script>

<div class="picture" aria-hidden="true">
  <p>{of === "archive" ? `${name}.zip` : name}</p>
  <ul>
    {#each lines as line (line)}
      <li><span class="patch"></span><span class="text">{line}</span></li>
    {/each}
  </ul>
</div>

<style>
  .picture {
    min-width: 0;
    font: var(--small);
  }

  p {
    width: fit-content;
    max-width: 100%;
    padding: 2px 8px;
    overflow: hidden;
    border-radius: var(--round-small);
    background: var(--chosen);
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  ul {
    margin-block-start: 4px;
    margin-inline-start: 12px;
    padding: 4px;
    border: 1px solid var(--seam);
    border-radius: var(--round);
    background: var(--paper);
    box-shadow: var(--shadow);
  }

  li {
    display: flex;
    align-items: center;
    gap: 8px;
    min-height: 24px;
    padding: 4px 8px;
  }

  .patch {
    flex: none;
    border-radius: 50%;
    width: 8px;
    height: 8px;
    background: var(--main);
  }

  .text {
    overflow-wrap: anywhere;
  }
</style>
