<script lang="ts">
  import Button from "$lib/components/Button.svelte";
  import Updates from "../Updates.svelte";
  import Checkbox from "$lib/components/Checkbox.svelte";
  import House from "$lib/components/House.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import Setting from "../Setting.svelte";
  import { getSettings } from "../state.svelte";

  const WEBSITE = "https://github.com/gcjjyy/babydeer";

  const model = getSettings();
  const { backend, startup } = model.app;

  let licences = $state("");
  void backend.licences().then((text) => (licences = text));
</script>

<Setting id="version" layout="own">
  <div class="about">
    <div class="picture"><House lit /></div>
    <div>
      <h3 class="selectable">{t("settings.version", { version: startup.version })}</h3>
      <p>{t("settings.versionHint")}</p>
      <Button onclick={() => backend.openUrl(WEBSITE)}>{t("settings.website")}</Button>
    </div>
  </div>
</Setting>
<Setting id="updates" layout="own">
  <Checkbox
    checked={model.settings.checkUpdates}
    onchange={(checkUpdates) => model.change({ checkUpdates })}
  >
    {t("settings.updates")}
  </Checkbox>
  <Updates app={model.app} manual />
</Setting>
<Setting id="licences" layout="below">
  <!-- svelte-ignore a11y_no_noninteractive_tabindex (it has to be scrolled with the keyboard) -->
  <pre class="selectable" tabindex="0" lang="en" dir="ltr">{licences}</pre>
</Setting>

<style>
  .about {
    display: flex;
    align-items: center;
    gap: 24px;
  }

  .picture {
    flex: none;
    width: 160px;
    height: 160px;
    overflow: hidden;
    border-radius: var(--round);
    background: var(--sky);
  }

  h3 {
    font: var(--title);
  }

  p {
    margin: 2px 0 12px;
    color: var(--ink-soft);
  }

  pre {
    max-height: 320px;
    padding: 12px;
    overflow: auto;
    border: 1px solid var(--seam);
    border-radius: var(--round);
    background: var(--paper);
    font: 12px/18px var(--mono);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
</style>
