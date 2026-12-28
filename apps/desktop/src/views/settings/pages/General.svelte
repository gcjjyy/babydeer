<script lang="ts">
  import Button from "$lib/components/Button.svelte";
  import Checkbox from "$lib/components/Checkbox.svelte";
  import Select from "$lib/components/Select.svelte";
  import { confirmAt } from "$lib/components/tips.svelte";
  import { formatNumber } from "$lib/i18n/format";
  import { t } from "$lib/i18n/index.svelte";
  import { bestLanguage, nameOfLanguage } from "$lib/i18n/language";
  import { languages } from "$lib/i18n/messages";
  import { hintOf } from "../pages";
  import Group from "../Group.svelte";
  import Setting from "../Setting.svelte";
  import { getSettings } from "../state.svelte";

  const model = getSettings();
  const { app } = model;
  const { settings } = $derived(model);

  const systemLanguage = nameOfLanguage(bestLanguage(app.startup.locales, languages));

  const cores = navigator.hardwareConcurrency;
  const counts = Array.from({ length: 10 }, (_, i) => 2 ** i).filter((count) => count < cores);

  async function save(event: MouseEvent & { currentTarget: HTMLElement }) {
    const button = event.currentTarget;
    const saved = await model.export(t("settings.transfer"), t("settings.exportName"));
    if (saved) confirmAt(t("settings.exported"), button);
  }

  async function load(event: MouseEvent & { currentTarget: HTMLElement }) {
    const button = event.currentTarget;
    if (await model.import(t("settings.transfer"))) confirmAt(t("settings.imported"), button);
  }
</script>

<Group>
  <Setting id="language">
    <Select
      label={t("settings.language")}
      hideLabel
      options={[
        { value: null, label: t("settings.languageSystem", { name: systemLanguage }) },
        ...languages.map((code) => ({ value: code, label: nameOfLanguage(code) })),
      ]}
      value={settings.language}
      onchange={(language) => model.change({ language })}
    />
  </Setting>
  <Setting id="theme">
    <Select
      label={t("settings.theme")}
      hideLabel
      options={(["system", "light", "dark"] as const).map((theme) => ({
        value: theme,
        label: t(`settings.theme_${theme}`),
      }))}
      value={settings.theme}
      onchange={(theme) => model.change({ theme })}
    />
  </Setting>
  <Setting id="accent">
    <Select
      label={t("settings.accent")}
      hideLabel
      options={(["green", "blue", "violet"] as const).map((accent) => ({
        value: accent,
        label: t(`settings.accent_${accent}`),
      }))}
      value={settings.accent}
      onchange={(accent) => model.change({ accent })}
    />
  </Setting>
  <Setting id="autoPictures" layout="own">
    <Checkbox
      look="setting"
      checked={settings.autoPictures}
      onchange={(autoPictures) => model.change({ autoPictures })}
    >
      {t("settings.autoPictures")}
    </Checkbox>
  </Setting>
</Group>
<Group>
  <Setting id="remember" layout="own">
    <Checkbox
      look="setting"
      checked={settings.remember}
      onchange={(remember) => model.change({ remember })}
      hint={hintOf("remember") ?? undefined}
    >
      {t("settings.remember")}
    </Checkbox>
  </Setting>
  <Setting id="lowPriority" layout="own">
    <Checkbox
      look="setting"
      checked={settings.lowPriority}
      onchange={(lowPriority) => model.change({ lowPriority })}
      hint={hintOf("lowPriority") ?? undefined}
    >
      {t("settings.lowPriority")}
    </Checkbox>
  </Setting>
  <Setting id="threads">
    <Select
      label={t("settings.threads")}
      hideLabel
      options={[
        { value: 0, label: t("formats.automatic") },
        ...counts.map((count) => ({ value: count, label: formatNumber(count) })),
        { value: cores, label: t("settings.threadsAll", { count: cores }) },
      ]}
      value={settings.threads}
      onchange={(threads) => model.change({ threads })}
    />
  </Setting>
</Group>
<Group>
  <Setting id="transfer">
    <div class="buttons">
      <Button onclick={save}>{t("settings.export")}</Button>
      <Button onclick={load}>{t("settings.import")}</Button>
    </div>
  </Setting>
  <Setting id="setup">
    <Button onclick={() => app.show({ name: "setup" })}>{t("settings.setupAgain")}</Button>
  </Setting>
</Group>

<style>
  .buttons {
    display: flex;
    flex-wrap: wrap;
    justify-content: end;
    gap: 8px;
  }
</style>
