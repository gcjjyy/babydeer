<!--
@component
Asks for the password of an archive. A wrong one stays in the field, so that it
can be corrected.
-->
<script lang="ts">
  import { untrack } from "svelte";
  import Button from "$lib/components/Button.svelte";
  import Checkbox from "$lib/components/Checkbox.svelte";
  import Panel from "$lib/components/Panel.svelte";
  import PasswordField from "$lib/components/PasswordField.svelte";
  import { t } from "$lib/i18n/index.svelte";

  interface Props {
    /** Name of the archive. */
    name: string;
    /** How many wrong passwords there were. */
    refusals?: number;
    /** Something else worth knowing. */
    hint?: string | undefined;
    /** Offers to save the password on this computer. */
    canRemember?: boolean;
    onunlock: (password: string, remember: boolean) => void;
    /** Goes on with the other archives. */
    onskip?: (() => void) | undefined;
    closeLabel?: string;
    onclose: () => void;
  }
  let {
    name,
    refusals = 0,
    hint,
    canRemember = true,
    onunlock,
    onskip,
    closeLabel = t("common.cancel"),
    onclose,
  }: Props = $props();

  let password = $state("");
  let remember = $state(false);
  /** The password that was wrong; the message disappears when it is edited. */
  let refused: string | null = $state(null);
  let input: HTMLInputElement | undefined = $state();

  $effect(() => {
    if (refusals === 0) return;
    refused = untrack(() => password);
    input?.focus();
    input?.select();
  });
</script>

<Panel
  title={t("jobs.passwordTitle", { name })}
  main={{
    label: t("jobs.unlock"),
    run: () => (password ? onunlock(password, canRemember && remember) : input?.focus()),
  }}
  {closeLabel}
  {onclose}
>
  {#if hint}<p>{hint}</p>{/if}
  <div class="fields">
    <PasswordField
      label={t("jobs.password")}
      data-autofocus
      bind:value={password}
      bind:input
      error={password === refused ? t("jobs.passwordWrong") : null}
    />
    {#if canRemember}
      <Checkbox bind:checked={remember}>{t("jobs.rememberPassword")}</Checkbox>
    {/if}
  </div>
  {#snippet actions()}
    {#if onskip}<Button onclick={onskip}>{t("jobs.skipArchive")}</Button>{/if}
  {/snippet}
</Panel>

<style>
  p {
    margin-bottom: 12px;
    color: var(--ink-soft);
  }

  .fields {
    display: grid;
    justify-items: start;
    gap: 12px;
    max-width: 360px;
  }

  .fields > :global(.field) {
    width: 100%;
  }
</style>
