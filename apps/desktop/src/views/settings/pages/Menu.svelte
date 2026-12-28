<script lang="ts">
  import Checkbox from "$lib/components/Checkbox.svelte";
  import MenuPicture from "$lib/components/MenuPicture.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import ExtractPresets from "../ExtractPresets.svelte";
  import MenuItems from "../MenuItems.svelte";
  import { hintOf } from "../pages";
  import Group from "../Group.svelte";
  import Setting from "../Setting.svelte";
  import { getSettings } from "../state.svelte";

  const model = getSettings();
  const { platform } = model.app.startup;
  const { settings, wanted } = $derived(model);
  const menu = $derived(wanted?.menu);
  const impossible = $derived(model.system?.noMenu && !menu?.installed);
  const inMenu = $derived(settings.presets.filter((preset) => preset.inMenu));
</script>

<Group>
  {#if menu}
    <Setting id="menu" layout="own">
      <Checkbox
        look="setting"
        checked={menu.installed}
        disabled={impossible}
        onchange={(installed) => model.changeSystem({ menu: { ...menu, installed } })}
        hint={impossible ? t("setup.noMenu") : (hintOf("menu", platform) ?? undefined)}
      >
        {t("settings.menu")}
      </Checkbox>
      {#if model.menuFailed && !menu.installed}
        <p role="alert">
          {t(platform === "macos" ? "setup.failedFinderMenu" : "setup.failedMenu")}
        </p>
      {/if}
    </Setting>
    {#if menu.installed}
      <Setting id="menuItems" layout="below">
        <div class="items">
          <MenuItems
            items={menu.items}
            onchange={(items) => model.changeSystem({ menu: { ...menu, items } })}
          />
          <div class="pictures">
            <p>{t("settings.menuPicture")}</p>
            <MenuPicture
              items={menu.items}
              of="archive"
              presets={settings.extractPresets.map((preset) => preset.name)}
            />
            <MenuPicture
              items={menu.items}
              of="files"
              presets={inMenu.map((preset) => preset.name)}
            />
          </div>
        </div>
      </Setting>
      <Setting id="menuExtractPresets" layout="below">
        {#key settings.extractPresets}
          <ExtractPresets />
        {/key}
      </Setting>
      {#if settings.presets.length > 0}
        <Setting id="menuPresets" layout="below">
          <div class="presets">
            {#each settings.presets as preset (preset.name)}
              <Checkbox
                checked={preset.inMenu}
                onchange={(on) =>
                  model.change({
                    presets: settings.presets.map((p) => (p === preset ? { ...p, inMenu: on } : p)),
                  })}
              >
                {preset.name}
              </Checkbox>
            {/each}
          </div>
        </Setting>
      {/if}
    {/if}
  {/if}
</Group>

<style>
  [role="alert"] {
    margin-top: 8px;
    color: var(--safflower);
  }

  .items {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(0, 220px);
    gap: 32px;
  }

  .pictures {
    display: grid;
    align-content: start;
    gap: 16px;
  }

  .pictures p {
    font: var(--small);
    color: var(--ink-soft);
  }

  .presets {
    display: grid;
    justify-items: start;
    gap: 8px;
  }

  @media (max-width: 719px) {
    .items {
      grid-template-columns: minmax(0, 1fr);
    }
  }
</style>
