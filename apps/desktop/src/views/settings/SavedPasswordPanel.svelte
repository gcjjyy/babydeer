<!--
@component
Adds, renames or forgets a saved password.
-->
<script lang="ts">
  import type { MainAction } from "$lib/components/Doorstep.svelte";
  import Field from "$lib/components/Field.svelte";
  import Panel from "$lib/components/Panel.svelte";
  import PasswordField from "$lib/components/PasswordField.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import type { Asking } from "./passwords.svelte";
  import { getSettings } from "./state.svelte";

  interface Props {
    asking: Asking;
  }
  let { asking }: Props = $props();

  const settings = getSettings();
  const { passwords } = settings;

  // svelte-ignore state_referenced_locally (it is edited from here on)
  let name = $state(asking.kind === "add" ? "" : asking.entry.name);
  let password = $state("");

  const title = $derived.by(() => {
    if (asking.kind === "add") return t("settings.passwordAdd");
    const { name } = asking.entry;
    if (asking.kind === "rename") return t("settings.passwordRename");
    return t("settings.passwordQuestion", { name });
  });

  const main = $derived.by((): MainAction => {
    if (asking.kind === "remove") {
      const { entry } = asking;
      const run = () => finish(passwords.remove(entry));
      return { label: t("settings.passwordForget"), look: "danger", run };
    }
    const disabled = name.trim() === "" || (asking.kind === "add" && password === "");
    return { label: t("settings.passwordSave"), run: save, disabled };
  });

  function save() {
    if (asking.kind === "rename") finish(passwords.rename(asking.entry, name.trim()));
    else finish(passwords.add(name.trim(), password));
  }

  function finish(work: Promise<void>) {
    close();
    void settings.attempt(() => work);
  }

  function close() {
    passwords.asking = null;
  }
</script>

<Panel {title} {main} closeLabel={t("common.cancel")} onclose={close}>
  {#if asking.kind === "remove"}
    <p>{t("settings.passwordQuestionHint")}</p>
  {:else}
    <div class="fields">
      <Field
        label={t("settings.passwordName")}
        hint={t("settings.passwordNameHint")}
        maxlength={80}
        data-autofocus
        bind:value={name}
      />
      {#if asking.kind === "add"}
        <PasswordField
          label={t("jobs.password")}
          autocomplete="new-password"
          bind:value={password}
        />
      {/if}
    </div>
  {/if}
</Panel>

<style>
  .fields {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(200px, 320px));
    gap: 12px 16px;
  }
</style>
