<!--
@component
One line about the archive that needs a decision, the most important one only.
-->
<script lang="ts">
  import { advise, explain } from "$lib/api/problem";
  import Notice from "$lib/components/Notice.svelte";
  import { encodingName } from "$lib/encodings";
  import { t } from "$lib/i18n/index.svelte";
  import { fileName } from "$lib/paths";
  import type { ArchiveState } from "./state.svelte";

  interface Props {
    archive: ArchiveState;
  }
  let { archive }: Props = $props();

  const changed = $derived(archive.canEdit ? archive.changedEntries : []);
  const warning = $derived(archive.warningSeen ? undefined : archive.archive?.warnings[0]);
  const guessed = $derived(archive.encodingAccepted ? null : (archive.archive?.encoding ?? null));
</script>

<!-- Here from the beginning: screen readers only tell what changes in it. -->
<div role="status">
  {#if changed.length > 0}
    <Notice
      icon="editFile"
      text={changed.length === 1
        ? t("archive.entryChanged", { name: fileName(changed[0]!) })
        : t("archive.entriesChanged", { count: changed.length })}
      action={{ label: t("archive.saveEntry"), run: () => archive.saveChangedEntries() }}
      ondismiss={() => (archive.changedEntries = [])}
    />
  {:else if warning}
    <Notice
      icon="warning"
      alarming
      text={explain(warning)}
      detail={advise(warning) ?? undefined}
      action={{ label: t("jobs.repairArchive"), run: () => archive.repair() }}
      ondismiss={() => (archive.warningSeen = true)}
    />
  {:else if guessed}
    <Notice
      icon="encoding"
      text={t("archive.namesReadAs", { encoding: encodingName(guessed) })}
      action={{ label: t("archive.change"), run: () => (archive.panel = { kind: "encoding" }) }}
      ondismiss={() => (archive.encodingAccepted = true)}
    />
  {/if}
</div>
