<script lang="ts">
  import Button from "$lib/components/Button.svelte";
  import Checkbox from "$lib/components/Checkbox.svelte";
  import { confirmAt } from "$lib/components/tips.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import { hintOf } from "../pages";
  import Group from "../Group.svelte";
  import Setting from "../Setting.svelte";
  import { getSettings } from "../state.svelte";

  const model = getSettings();
  const { backend } = model.app;
  const path = $derived(model.system?.commandLine.path);

  /** Assistants read it, not people, so it is not translated. */
  const INSTRUCTION =
    "Use the command `babydeer` for archives (ZIP, 7z, RAR, TAR, ALZ, EGG and many more). " +
    "Run `babydeer guide` first: it explains the command on one page.";

  async function copy(event: MouseEvent & { currentTarget: HTMLElement }) {
    const button = event.currentTarget;
    await backend.copyText(INSTRUCTION);
    confirmAt(t("settings.copied"), button);
  }
</script>

<Group>
  {#if model.wanted}
    <Setting id="commandLine" layout="own">
      <Checkbox
        look="setting"
        checked={model.wanted.commandLine}
        onchange={(commandLine) => model.changeSystem({ commandLine })}
        hint={path ? t("settings.commandLinePath", { path }) : (hintOf("commandLine") ?? undefined)}
      >
        {t("settings.commandLine")}
      </Checkbox>
    </Setting>
  {/if}
  <Setting id="assistants" layout="below">
    <div class="instruction">
      <p class="selectable" lang="en" dir="ltr">{INSTRUCTION}</p>
      <Button onclick={copy}>{t("settings.copy")}</Button>
    </div>
  </Setting>
</Group>

<style>
  .instruction {
    display: flex;
    align-items: start;
    justify-content: space-between;
    gap: 12px;
    padding: 8px 8px 8px 12px;
    border: 1px solid var(--seam);
    border-radius: var(--round);
    background: var(--paper);
  }

  p {
    min-width: 0;
    padding-block: 6px;
    font: 12px/18px var(--mono);
    overflow-wrap: anywhere;
  }
</style>
