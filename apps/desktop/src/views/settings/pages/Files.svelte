<script lang="ts">
  import FileTypeHelp from "$lib/components/FileTypeHelp.svelte";
  import FileTypes from "$lib/components/FileTypes.svelte";
  import Select from "$lib/components/Select.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import Setting from "../Setting.svelte";
  import { getSettings } from "../state.svelte";

  const model = getSettings();
  const { settings, system, wanted } = $derived(model);

  const refused = $derived(model.refused.map((type) => type.name).join(", "));
</script>

<svelte:window onfocus={() => model.lookAgain()} />

<Setting id="doubleClick">
  <Select
    label={t("settings.doubleClick")}
    hideLabel
    options={(["open", "extract"] as const).map((action) => ({
      value: action,
      label: t(`settings.doubleClick_${action}`),
    }))}
    value={settings.extract.doubleClick}
    onchange={(doubleClick) => model.extract({ doubleClick })}
  />
</Setting>
<Setting id="types" layout="below">
  {#if refused}
    <div class="refused" role="alert">
      <p><strong>{t("setup.confirmFiles", { types: refused })}</strong></p>
      <FileTypeHelp />
    </div>
  {/if}
  {#if system && wanted}
    <FileTypes
      associations={system.associations}
      chosen={wanted.associations}
      onchange={(associations) => model.changeSystem({ associations })}
    />
  {/if}
</Setting>

<style>
  .refused {
    display: grid;
    justify-items: start;
    gap: 4px;
    margin-bottom: 16px;
    padding: 10px 12px;
    border-radius: var(--round);
    background: var(--sill);
  }

  .refused :global(.button) {
    margin-top: 6px;
  }
</style>
