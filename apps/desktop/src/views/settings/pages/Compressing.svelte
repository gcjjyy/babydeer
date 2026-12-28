<script lang="ts">
  import Button from "$lib/components/Button.svelte";
  import Checkbox from "$lib/components/Checkbox.svelte";
  import Field from "$lib/components/Field.svelte";
  import FolderField from "$lib/components/FolderField.svelte";
  import Select from "$lib/components/Select.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import { previewName, validTemplate } from "../../create/nameTemplate";
  import { EFFORTS, effortOf, levelOf, parsePatterns, parseSize } from "../../create/options";
  import SplitChoice from "../../create/SplitChoice.svelte";
  import { hintOf } from "../pages";
  import Group from "../Group.svelte";
  import Setting from "../Setting.svelte";
  import { getSettings } from "../state.svelte";

  const model = getSettings();
  const { app } = model;
  const { create, presets } = $derived(model.settings);

  const formats = app.startup.formats.filter((format) => format.write);
  const write = $derived(app.format(create.format)?.write);
  const methods = $derived(write?.methods.filter((method) => method.levels) ?? []);

  let draft: string | null = $state(null);
  const pattern = $derived(draft ?? create.nameTemplate);
  const valid = $derived(validTemplate(pattern));

  function updateTemplate(value: string) {
    draft = value;
    if (validTemplate(value)) {
      model.create({ nameTemplate: value });
      draft = null;
    }
  }

  /** Another size of the parts while it is being typed. */
  let ownSize: string | null = $state(null);
  $effect(() => {
    const size = ownSize === null ? null : parseSize(ownSize);
    if (size !== null && size !== create.volumeSize) model.create({ volumeSize: size });
  });

  function chooseFormat(format: string) {
    // No two formats have the same methods and options.
    model.create({ format, method: null, cipher: null, solid: null, extra: {} });
  }
</script>

<Group>
  <Setting id="format">
    <Select
      label={t("settings.format")}
      hideLabel
      options={formats.map(({ id, name }) => ({ value: id, label: name }))}
      value={create.format}
      onchange={chooseFormat}
    />
  </Setting>
  {#if methods.length > 0}
    <Setting id="level">
      <Select
        label={t("settings.level")}
        hideLabel
        options={EFFORTS.map((effort) => ({ value: effort, label: t(`create.effort_${effort}`) }))}
        value={effortOf(create.level)}
        onchange={(effort) => model.create({ level: levelOf(effort) })}
      />
    </Setting>
  {/if}
  {#if methods.length > 1}
    <Setting id="method">
      <Select
        label={t("settings.method")}
        hideLabel
        options={[
          { value: null, label: t("formats.automatic") },
          ...methods.map(({ id, name }) => ({ value: id, label: name })),
        ]}
        value={create.method}
        onchange={(method) => model.create({ method })}
      />
    </Setting>
  {/if}
  {#if write?.volumes}
    <Setting id="split">
      <SplitChoice
        value={create.volumeSize}
        onchange={(volumeSize) => model.create({ volumeSize })}
        bind:own={ownSize}
        stacked
      />
    </Setting>
  {/if}
</Group>
<Group>
  <Setting id="dateSuffix" layout={create.dateSuffix === "custom" ? "below" : "beside"}>
    <Select
      label={t("settings.dateSuffix")}
      hideLabel
      options={[
        { value: "none", label: "archive" },
        { value: "date", label: "archive_2026-12-27" },
        { value: "datetime", label: "archive_2026-12-27_15-30-00" },
        { value: "custom", label: t("create.customName") },
      ]}
      value={create.dateSuffix}
      onchange={(dateSuffix) => {
        draft = null;
        model.create({ dateSuffix });
      }}
    />
    {#if create.dateSuffix === "custom"}
      <div class="template">
        <Field
          label={t("create.customName")}
          hideLabel
          value={pattern}
          oninput={(event) => updateTemplate(event.currentTarget.value)}
          hint={t("create.templateHint", { name: "{name}" })}
          error={valid ? null : t("create.templateInvalid", { name: "{name}" })}
        />
        {#if valid}
          <p dir="auto">
            {previewName(pattern, "archive")}.{app.format(create.format)?.extensions[0]}
          </p>
        {/if}
      </div>
    {/if}
  </Setting>
  <Setting id="saveTo">
    <FolderField
      look="field"
      label={t("settings.saveTo")}
      title={t("settings.saveTo")}
      value={create.destination}
      beside={null}
      besideLabel={t("create.besideFiles")}
      onchange={(destination) => model.create({ destination })}
    />
  </Setting>
</Group>
<Group>
  <Setting id="createJunk" layout="own">
    <Checkbox
      look="setting"
      checked={create.skipJunk}
      onchange={(skipJunk) => model.create({ skipJunk })}
      hint={hintOf("createJunk") ?? undefined}
    >
      {t("settings.createJunk")}
    </Checkbox>
  </Setting>
  <Setting id="createExclude">
    <Field
      label={t("settings.createExclude")}
      hideLabel
      value={create.exclude.join(", ")}
      onchange={(event) => model.create({ exclude: parsePatterns(event.currentTarget.value) })}
    />
  </Setting>
  <Setting id="followLinks" layout="own">
    <Checkbox
      look="setting"
      checked={create.followLinks}
      onchange={(followLinks) => model.create({ followLinks })}
      hint={hintOf("followLinks") ?? undefined}
    >
      {t("settings.followLinks")}
    </Checkbox>
  </Setting>
</Group>
<Group>
  <Setting id="test" layout="own">
    <Checkbox
      look="setting"
      checked={create.test}
      onchange={(test) => model.create({ test })}
      hint={hintOf("test") ?? undefined}
    >
      {t("settings.test")}
    </Checkbox>
  </Setting>
  <Setting id="trashSource" layout="own">
    <Checkbox
      look="setting"
      checked={create.trashSource}
      onchange={(trashSource) => model.create({ trashSource })}
    >
      {t("settings.trashSource")}
    </Checkbox>
  </Setting>
</Group>
<Group>
  <Setting id="presets" layout="below">
    {#if presets.length === 0}
      <p>{t("settings.presetsNone")}</p>
    {:else}
      <ul>
        {#each presets as preset (preset.name)}
          <li>
            <span class="name">{preset.name}</span>
            <Checkbox
              checked={preset.inMenu}
              onchange={(on) =>
                model.change({
                  presets: presets.map((p) => (p === preset ? { ...p, inMenu: on } : p)),
                })}
            >
              {t("settings.presetInMenu")}
            </Checkbox>
            <Button look="quiet" onclick={() => model.removePreset(preset.name)}>
              {t("settings.presetRemove")}
            </Button>
          </li>
        {/each}
      </ul>
    {/if}
  </Setting>
</Group>

<style>
  .template {
    margin-top: 8px;
    overflow-wrap: anywhere;
  }

  .template p {
    margin-top: 4px;
    font-weight: 600;
  }

  p {
    color: var(--ink-soft);
  }

  li {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px 16px;
    min-height: 36px;
  }

  .name {
    flex: 1;
    min-width: 120px;
    font-weight: 500;
    overflow-wrap: anywhere;
  }

  li :global(.button) {
    margin-inline-end: -12px;
  }
</style>
