<!--
@component
The window is to be closed, but files were changed in other programs, and the archive does
not have the changes yet.
-->
<script lang="ts">
  import { untrack } from "svelte";
  import { getApp } from "$lib/app.svelte";
  import Button from "$lib/components/Button.svelte";
  import Panel from "$lib/components/Panel.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import { fileName } from "$lib/paths";

  const app = getApp();
  // They stay the same while the panel goes away, when nothing is unsaved any more.
  const archive = untrack(() => app.unsaved!);
  const changed = untrack(() => archive.changedEntries);

  async function save() {
    app.closing = false;
    await archive.saveChangedEntries();
    // Otherwise the archive says why it did not work.
    if (archive.changedEntries.length === 0) app.close();
  }
</script>

<Panel
  title={changed.length === 1
    ? t("archive.entryChanged", { name: fileName(changed[0]!) })
    : t("archive.entriesChanged", { count: changed.length })}
  main={{ label: t("archive.saveEntry"), run: save }}
  closeLabel={t("common.cancel")}
  closeAs="cross"
  onclose={() => (app.closing = false)}
>
  <ul>
    {#each changed as entry (entry)}<li dir="auto">{entry}</li>{/each}
  </ul>
  {#snippet actions()}
    <Button onclick={() => app.backend.closeWindow()}>{t("common.close")}</Button>
  {/snippet}
</Panel>

<style>
  ul {
    color: var(--ink-soft);
    overflow-wrap: anywhere;
  }
</style>
