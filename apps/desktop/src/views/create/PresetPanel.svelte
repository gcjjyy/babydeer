<!--
@component
Gives the current choices a name.
-->
<script lang="ts">
  import { asProblem, explain } from "$lib/api/problem";
  import Checkbox from "$lib/components/Checkbox.svelte";
  import Field from "$lib/components/Field.svelte";
  import Panel from "$lib/components/Panel.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import type { CreateState } from "./state.svelte";

  interface Props {
    create: CreateState;
    onclose: () => void;
  }
  let { create, onclose }: Props = $props();

  let name = $state("");
  let inMenu = $state(false);
  /** The preset could not be saved. It is known by this name nevertheless, and can be saved again. */
  let failure = $state.raw<{ name: string; why: string } | null>(null);

  const again = $derived(failure?.name === name.trim());
  const taken = $derived(
    !again && create.presets.some((preset) => preset.own && preset.id === name.trim()),
  );
  const error = $derived.by(() => {
    if (taken) return t("create.presetTaken");
    return again ? failure!.why : null;
  });

  async function save() {
    const wanted = name.trim();
    try {
      await create.savePreset(wanted, inMenu);
      onclose();
    } catch (error) {
      failure = { name: wanted, why: explain(asProblem(error)) };
    }
  }
</script>

<Panel
  title={t("create.presetTitle")}
  main={{ label: t("create.presetSave"), run: save, disabled: name.trim() === "" || taken }}
  closeLabel={t("common.cancel")}
  {onclose}
>
  <div class="preset">
    <p>{t("create.presetHint")}</p>
    <Field label={t("create.presetName")} maxlength={40} data-autofocus bind:value={name} {error} />
    <Checkbox bind:checked={inMenu}>{t("create.presetInMenu")}</Checkbox>
  </div>
</Panel>

<style>
  .preset {
    display: grid;
    justify-items: start;
    gap: 12px;
  }

  .preset > :global(.field) {
    width: min(100%, 360px);
  }
</style>
