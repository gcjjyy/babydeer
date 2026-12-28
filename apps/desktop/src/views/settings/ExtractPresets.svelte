<!-- A shortcut uses the folder chosen here, independently of the usual destination. -->
<script lang="ts">
  import { tick } from "svelte";
  import type { ExtractPreset } from "$lib/api/types";
  import Button from "$lib/components/Button.svelte";
  import Field from "$lib/components/Field.svelte";
  import Select from "$lib/components/Select.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import { fileName, visiblePath } from "$lib/paths";
  import { getSettings } from "./state.svelte";

  const model = getSettings();
  const presets = $derived(model.settings.extractPresets);
  let editing = $state<string | null>(null);
  let draft = $state<ExtractPreset | null>(null);
  let input = $state<HTMLInputElement>();
  const name = $derived(draft?.name.trim() ?? "");
  const taken = $derived(presets.some((p) => p.name === name && p.name !== editing));
  const valid = $derived(name !== "" && !taken && visiblePath(name) === name);

  async function edit(preset: ExtractPreset, original: string | null) {
    editing = original;
    draft = { ...preset };
    await tick();
    input?.focus();
    input?.select();
  }

  async function choose() {
    await model.attempt(async () => {
      const path = await model.app.chooseFolder(
        t("archive.chooseDestination"),
        draft?.path ?? null,
      );
      if (!path) return;
      if (draft) {
        draft.path = path;
      } else {
        await edit(
          {
            name: Array.from(fileName(path)).slice(0, 48).join(""),
            path,
            folder: model.settings.extract.folder,
            conflicts: "ask",
          },
          null,
        );
      }
    });
  }

  function save(event: SubmitEvent) {
    event.preventDefault();
    if (!draft || !valid) return;
    const preset = { ...draft, name };
    const extractPresets =
      editing === null
        ? [...presets, preset]
        : presets.map((p) => (p.name === editing ? preset : p));
    model.change({ extractPresets });
    draft = null;
  }
</script>

{#if presets.length}
  <ul>
    {#each presets as preset (preset.name)}
      <li>
        <div>
          <strong><bdi>{preset.name}</bdi></strong>
          <small><bdi>{visiblePath(preset.path)}</bdi></small>
          <small>
            {t(`settings.folder_${preset.folder}`)} · {t(`settings.conflicts_${preset.conflicts}`)}
          </small>
        </div>
        <Button look="quiet" disabled={!!draft} onclick={() => edit(preset, preset.name)}>
          {t("archive.change")}
        </Button>
        <Button
          look="quiet"
          disabled={!!draft}
          onclick={() => model.removeExtractPreset(preset.name)}
        >
          {t("settings.presetRemove")}
        </Button>
      </li>
    {/each}
  </ul>
{/if}

{#if draft}
  <form onsubmit={save}>
    <div class="path">
      <bdi>{visiblePath(draft.path)}</bdi>
      <Button onclick={choose}>{t("common.otherFolder")}</Button>
    </div>
    <Field
      label={t("create.presetName")}
      bind:input
      bind:value={draft.name}
      maxlength={48}
      error={taken ? t("create.presetTaken") : null}
    />
    <div class="choices">
      <Select
        label={t("settings.folder")}
        options={(["smart", "always", "never"] as const).map((value) => ({
          value,
          label: t(`settings.folder_${value}`),
        }))}
        bind:value={draft.folder}
      />
      <Select
        label={t("settings.conflicts")}
        options={(["ask", "rename", "skip"] as const).map((value) => ({
          value,
          label: t(`settings.conflicts_${value}`),
        }))}
        bind:value={draft.conflicts}
      />
    </div>
    <div class="buttons">
      <Button onclick={() => (draft = null)}>{t("common.cancel")}</Button>
      <Button type="submit" look="main" disabled={!valid}>{t("create.presetSave")}</Button>
    </div>
  </form>
{:else if presets.length < 12}
  <Button onclick={choose}>{t("archive.addFolder")}</Button>
{/if}

<style>
  li,
  .path,
  .buttons {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  li {
    padding-block: 8px;
  }
  li:not(:last-child) {
    border-bottom: 1px solid var(--seam);
  }
  li > div,
  .path bdi {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  small {
    display: block;
    color: var(--ink-soft);
    font: var(--small);
  }
  form,
  .choices {
    display: grid;
    gap: 12px;
    grid-template-columns: minmax(0, 1fr);
  }
  .buttons {
    justify-content: end;
    flex-wrap: wrap;
  }
  @media (min-width: 720px) {
    .choices {
      grid-template-columns: repeat(2, minmax(0, 1fr));
    }
  }
</style>
