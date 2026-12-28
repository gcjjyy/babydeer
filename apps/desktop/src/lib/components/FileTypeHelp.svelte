<!--
@component
How to finish choosing the default app when the system needs confirmation.
-->
<script lang="ts">
  import { getApp } from "$lib/app.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import Button from "./Button.svelte";

  const { backend, startup } = getApp();
</script>

{#if startup.platform === "macos"}
  <p>{t("setup.confirmHowMac")}</p>
{:else}
  {#if startup.platform === "windows"}
    <p>{t("setup.confirmHow")}</p>
  {/if}
  <Button onclick={() => backend.openSystemSettings()}>{t("setup.openSystemSettings")}</Button>
{/if}
