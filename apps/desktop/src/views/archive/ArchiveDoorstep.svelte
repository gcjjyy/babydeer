<script lang="ts">
  import { getApp } from "$lib/app.svelte";
  import Doorstep, { type MainAction } from "$lib/components/Doorstep.svelte";
  import DoorstepField from "$lib/components/DoorstepField.svelte";
  import FolderField from "$lib/components/FolderField.svelte";
  import type { MenuEntry } from "$lib/components/popup.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import { mainActionOf } from "$lib/jobs/actions";
  import JobButtons from "$lib/jobs/JobButtons.svelte";
  import JobStatus from "$lib/jobs/JobStatus.svelte";
  import { fileName } from "$lib/paths";
  import type { ArchiveState } from "./state.svelte";

  interface Props {
    archive: ArchiveState;
  }
  let { archive }: Props = $props();

  const app = getApp();

  const job = $derived(archive.job);
  const isEmpty = $derived(archive.archive?.files === 0 && archive.canEdit);
  const main = $derived.by((): MainAction | undefined => {
    if (archive.status !== "open" || archive.drag) return undefined;
    const forJob = job && mainActionOf(job, app.backend);
    if (forJob) return forJob;
    if (isEmpty) return { label: t("archive.addFiles"), run: () => archive.addFiles() };
    return {
      label: archive.extractLabel,
      disabled: !archive.canExtract,
      run: () => archive.extract(),
    };
  });

  function folderModes(): MenuEntry[] {
    return (["smart", "always", "never"] as const).map((mode) => ({
      label: t(`archive.folder_${mode}`),
      note: t(`archive.folder_${mode}_note`),
      radio: true,
      checked: archive.newFolder === mode,
      action: () => {
        archive.settle();
        archive.newFolder = mode;
      },
    }));
  }

  const dropped = $derived.by(() => {
    if (!archive.drag) return null;
    const { paths, folder } = archive.drag;
    const count = paths.length;
    if (paths.every((path) => app.isArchive(path))) return t("archive.dropArchives", { count });
    if (!archive.canEdit) return archive.whyNotEdit;
    return t("archive.dropFiles", { count, folder: fileName(folder) || archive.name });
  });
</script>

<Doorstep {main}>
  {#if archive.remark}
    <!-- For a moment, instead of what is there otherwise. -->
  {:else if dropped}
    <strong>{dropped}</strong>
  {:else if job}
    <JobStatus {job} />
  {:else if archive.status === "opening"}
    <strong class="late">{t("archive.opening")}</strong>
  {:else if !isEmpty}
    <FolderField
      label={t("archive.extractTo")}
      title={t("archive.chooseDestination")}
      value={archive.destination}
      beside={archive.beside}
      besideLabel={t("archive.besideArchive")}
      onchange={(destination) => archive.extractTo(destination)}
    />
    <DoorstepField
      label={t("archive.newFolder")}
      value={archive.folderToCreate ?? t("archive.noFolder")}
      entries={folderModes}
    />
  {/if}
  <!-- Here from the beginning: screen readers only tell what changes in it. -->
  <strong role="status" class={{ waiting: !archive.remark }}>{archive.remark}</strong>
  {#snippet actions()}
    <!-- While something is dragged, only what will happen when it is dropped. -->
    {#if job && !archive.drag}<JobButtons {job} onsettle={() => archive.settle()} />{/if}
  {/snippet}
</Doorstep>

<style>
  .waiting {
    position: absolute;
  }

  strong {
    overflow: hidden;
    font-weight: 600;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
</style>
