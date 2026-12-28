<!--
@component
Several archives at once: hardly anybody wants to look at all of them, so the first
offer is to extract them.
-->
<script lang="ts">
  import { getApp } from "$lib/app.svelte";
  import Button from "$lib/components/Button.svelte";
  import FileName from "$lib/components/FileName.svelte";
  import FolderField from "$lib/components/FolderField.svelte";
  import Panel from "$lib/components/Panel.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import { fileName, parentFolder } from "$lib/paths";
  import type { Destination } from "$lib/places";

  interface Props {
    paths: string[];
    onextract: (destination: Destination) => void;
    onclose: () => void;
  }
  let { paths, onextract, onclose }: Props = $props();

  const app = getApp();

  /** More names help nobody. */
  const LISTED = 4;
  /** More windows are not a help but a problem. */
  const MOST_WINDOWS = 8;

  let destination: Destination = $state.raw(app.settings.extract.destination);

  const listed = $derived(paths.length > LISTED + 1 ? paths.slice(0, LISTED) : paths);
  const beside = $derived.by(() => {
    const folders = new Set(paths.map(parentFolder));
    return folders.size === 1 ? [...folders][0]! : null;
  });
</script>

<Panel
  title={t("start.archivesQuestion", { count: paths.length })}
  main={{ label: t("start.extractAll"), run: () => onextract(destination) }}
  closeLabel={t("common.cancel")}
  closeAs="cross"
  {onclose}
>
  <ul>
    {#each listed as path (path)}
      <li><FileName name={fileName(path)} kind="archive" hint={path} /></li>
    {/each}
    {#if listed.length < paths.length}
      <li class="more">{t("start.moreArchives", { count: paths.length - listed.length })}</li>
    {/if}
  </ul>
  <Button
    onclick={() => {
      app.queue.add("extract", paths, app.settings, destination);
      onclose();
      app.show({ name: "queue" });
    }}
  >
    {t("jobs.queueAdd")}
  </Button>
  {#snippet note()}
    <FolderField
      label={t("archive.extractTo")}
      title={t("archive.chooseDestination")}
      value={destination}
      {beside}
      besideLabel={t("start.besideEach")}
      onchange={(value) => (destination = value)}
    />
  {/snippet}
  {#snippet actions()}
    {#if paths.length <= MOST_WINDOWS}
      <Button onclick={() => app.openEach(paths)}>{t("start.openEach")}</Button>
    {/if}
    <Button onclick={() => app.follow({ kind: "convert", archives: paths })}>
      {t("start.convertAll")}
    </Button>
  {/snippet}
</Panel>

<style>
  li {
    max-width: 480px;
    min-height: 24px;
  }

  .more {
    padding-inline-start: 24px;
    color: var(--ink-soft);
  }
</style>
