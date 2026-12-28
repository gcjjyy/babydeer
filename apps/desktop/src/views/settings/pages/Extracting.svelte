<script lang="ts">
  import Checkbox from "$lib/components/Checkbox.svelte";
  import Field from "$lib/components/Field.svelte";
  import FolderField from "$lib/components/FolderField.svelte";
  import Select from "$lib/components/Select.svelte";
  import { encodingName } from "$lib/encodings";
  import { t } from "$lib/i18n/index.svelte";
  import { parsePatterns } from "../../create/options";
  import { hintOf } from "../pages";
  import Group from "../Group.svelte";
  import Setting from "../Setting.svelte";
  import { getSettings } from "../state.svelte";

  const model = getSettings();
  const { startup } = model.app;
  const { extract } = $derived(model.settings);
</script>

<Group>
  <Setting id="extractTo">
    <FolderField
      look="field"
      label={t("settings.extractTo")}
      title={t("settings.extractTo")}
      value={extract.destination}
      beside={null}
      besideLabel={t("archive.besideArchive")}
      onchange={(destination) => model.extract({ destination })}
    />
  </Setting>
  <Setting id="folder">
    <Select
      label={t("settings.folder")}
      hideLabel
      options={(["smart", "always", "never"] as const).map((mode) => ({
        value: mode,
        label: t(`settings.folder_${mode}`),
      }))}
      value={extract.folder}
      onchange={(folder) => model.extract({ folder })}
    />
  </Setting>
  <Setting id="conflicts">
    <Select
      label={t("settings.conflicts")}
      hideLabel
      options={(["ask", "rename", "overwrite", "newer", "skip"] as const).map((policy) => ({
        value: policy,
        label: t(`settings.conflicts_${policy}`),
      }))}
      value={extract.conflicts}
      onchange={(conflicts) => model.extract({ conflicts })}
    />
  </Setting>
</Group>
<Group>
  <Setting id="openFolder" layout="own">
    <Checkbox
      look="setting"
      checked={extract.openFolder}
      onchange={(openFolder) => model.extract({ openFolder })}
    >
      {t("settings.openFolder")}
    </Checkbox>
  </Setting>
  <Setting id="closeWindow" layout="own">
    <Checkbox
      look="setting"
      checked={extract.closeWindow}
      onchange={(closeWindow) => model.extract({ closeWindow })}
    >
      {t("settings.closeWindow")}
    </Checkbox>
  </Setting>
  <Setting id="trashArchive" layout="own">
    <Checkbox
      look="setting"
      checked={extract.trashArchive}
      onchange={(trashArchive) => model.extract({ trashArchive })}
    >
      {t("settings.trashArchive")}
    </Checkbox>
  </Setting>
</Group>
<Group>
  <Setting id="extractJunk" layout="own">
    <Checkbox
      look="setting"
      checked={extract.skipJunk}
      onchange={(skipJunk) => model.extract({ skipJunk })}
      hint={hintOf("extractJunk") ?? undefined}
    >
      {t("settings.extractJunk")}
    </Checkbox>
  </Setting>
  <Setting id="extractExclude">
    <Field
      label={t("settings.extractExclude")}
      hideLabel
      value={extract.exclude.join(", ")}
      onchange={(event) => model.extract({ exclude: parsePatterns(event.currentTarget.value) })}
    />
  </Setting>
  {#each ["maxFiles", "maxMib"] as const as key}
    <Setting id={key}>
      <Field
        label={t(`settings.${key}`)}
        hideLabel
        type="number"
        min="1"
        step="1"
        placeholder={t("formats.automatic")}
        value={extract[key] ? String(extract[key]) : ""}
        onchange={(event) => {
          const field = event.currentTarget;
          if (!field.value && field.validity.valid) model.extract({ [key]: 0 });
          else if (field.validity.valid && Number.isSafeInteger(field.valueAsNumber))
            model.extract({ [key]: field.valueAsNumber });
          else field.value = extract[key] ? String(extract[key]) : "";
        }}
      />
    </Setting>
  {/each}
  <Setting id="encoding">
    <Select
      label={t("settings.encoding")}
      hideLabel
      options={[
        { value: null, label: t("formats.automatic") },
        ...startup.encodings.map((id) => ({ value: id, label: encodingName(id) })),
      ]}
      value={extract.encoding}
      onchange={(encoding) => model.extract({ encoding })}
    />
  </Setting>
</Group>
