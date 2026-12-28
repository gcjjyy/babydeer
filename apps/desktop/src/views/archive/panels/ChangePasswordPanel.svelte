<!--
@component
A password for the whole archive: the first one, another one, or none any more.
-->
<script lang="ts">
  import Checkbox from "$lib/components/Checkbox.svelte";
  import Choice from "$lib/components/Choice.svelte";
  import Panel from "$lib/components/Panel.svelte";
  import PasswordField from "$lib/components/PasswordField.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import { hintFor } from "$lib/password";
  import type { ArchiveState } from "../state.svelte";

  interface Props {
    archive: ArchiveState;
    onclose: () => void;
  }
  let { archive, onclose }: Props = $props();

  // svelte-ignore state_referenced_locally (it is chosen from here on)
  const { encrypted, namesEncrypted } = archive.archive!;

  let wish: "set" | "none" = $state("set");
  let password = $state("");
  let hideNames = $state(namesEncrypted);

  const hint = $derived(hintFor(password, archive.writing?.asciiPasswords));

  const main = $derived.by(() => {
    if (wish === "none") {
      return { label: t("archive.removePassword"), run: () => archive.changePassword(null, false) };
    }
    return {
      label: t(encrypted ? "archive.changePassword" : "archive.setPassword"),
      disabled: password === "",
      run: () => archive.changePassword(password, hideNames),
    };
  });
</script>

<Panel
  title={t(encrypted ? "archive.changePassword" : "archive.setPassword")}
  {main}
  closeLabel={t("common.cancel")}
  {onclose}
>
  <div class="stack">
    {#if encrypted}
      <Choice
        label={t("create.password")}
        options={(["set", "none"] as const).map((value) => ({
          value,
          label: t(`create.password_${value}`),
        }))}
        bind:value={wish}
      />
    {/if}
    {#if wish === "set"}
      <PasswordField
        label={t("create.newPassword")}
        autocomplete="new-password"
        data-autofocus
        bind:value={password}
        hint={hint && t(hint)}
      />
      {#if archive.writing?.encryptNames}
        <Checkbox bind:checked={hideNames}>{t("create.hideNames")}</Checkbox>
      {/if}
    {/if}
    <p>{t("archive.passwordHint")}</p>
  </div>
</Panel>

<style>
  .stack {
    display: grid;
    gap: 12px;
    justify-items: start;
    max-width: 420px;
  }

  .stack > :global(.field) {
    width: 100%;
  }

  p {
    color: var(--ink-soft);
  }
</style>
