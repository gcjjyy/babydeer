<!--
@component
What a self-extracting program says and does.
-->
<script lang="ts">
  import type { SelfExtractor } from "$lib/api/types";
  import Field from "$lib/components/Field.svelte";
  import Select from "$lib/components/Select.svelte";
  import { t } from "$lib/i18n/index.svelte";

  interface Props {
    value: SelfExtractor;
    onchange: (value: SelfExtractor) => void;
  }
  let { value, onchange }: Props = $props();

  const FOLDERS = ["beside", "Desktop", "Documents", "ProgramFiles", "Temp"] as const;
  type Folder = (typeof FOLDERS)[number];

  /** "%Desktop%\Photos" in its two halves. */
  const parts = $derived.by(() => {
    const [, name, subfolder] = /^(?:%(\w+)%\\?)?(.*)$/.exec(value.folder)!;
    return { folder: (name ?? "beside") as Folder, subfolder: subfolder ?? "" };
  });

  function put(folder: Folder, subfolder: string) {
    const start = folder === "beside" ? "" : `%${folder}%`;
    const separator = start && subfolder ? "\\" : "";
    onchange({ ...value, folder: start + separator + subfolder });
  }
</script>

<div class="fields">
  <Field
    label={t("create.sfxTitle")}
    hint={t("create.sfxTitleHint")}
    value={value.title}
    oninput={(event) => onchange({ ...value, title: event.currentTarget.value })}
  />
  <Field
    label={t("create.sfxMessage")}
    value={value.message}
    oninput={(event) => onchange({ ...value, message: event.currentTarget.value })}
  />
  <Select
    label={t("create.sfxFolder")}
    options={FOLDERS.map((id) => ({ value: id, label: t(`create.sfxFolder_${id}`) }))}
    value={parts.folder}
    onchange={(folder) => put(folder, parts.subfolder)}
  />
  <Field
    label={t("create.sfxSubfolder")}
    value={parts.subfolder}
    oninput={(event) => put(parts.folder, event.currentTarget.value)}
  />
  <Field
    label={t("create.sfxRun")}
    hint={t("create.sfxRunHint")}
    value={value.run ?? ""}
    oninput={(event) => onchange({ ...value, run: event.currentTarget.value.trim() || null })}
  />
</div>

<style>
  .fields {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    align-items: start;
    gap: 12px;
    padding-block: 8px 4px;
  }

  .fields > :global(:last-child) {
    grid-column: 1 / -1;
  }
</style>
