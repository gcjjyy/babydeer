<script module lang="ts">
  let startupCheck: Promise<string | null> | undefined;
</script>

<script lang="ts">
  import { onMount } from "svelte";
  import type { App } from "$lib/app.svelte";
  import Button from "$lib/components/Button.svelte";
  import { t } from "$lib/i18n/index.svelte";

  let { app, manual = false }: { app: App; manual?: boolean } = $props();
  let busy = $state(false);
  let version: string | null = $state(null);
  let message = $state("");
  async function check(install: boolean) {
    if (busy) return;
    busy = true;
    message = "";
    try {
      const result = app.backend.checkUpdate(install);
      if (!install) startupCheck = result;
      version = await result;
      if (!version) message = t("settings.latest");
    } catch {
      message = t("settings.updateError");
    } finally {
      busy = false;
    }
  }
  onMount(() => {
    if (!manual && app.settings.checkUpdates) {
      startupCheck ??= app.backend.checkUpdate(false);
      void startupCheck.then((available) => (version = available)).catch(() => {});
    }
  });
</script>

{#if manual || version}
  <div class={{ notice: !manual }} role="status" aria-busy={busy}>
    {#if version}
      <Button disabled={busy || app.queue.active !== null} onclick={() => check(true)}>
        {t("settings.installUpdate", { version })}
      </Button>
    {:else}
      <Button disabled={busy} onclick={() => check(false)}>{t("settings.checkUpdate")}</Button>
    {/if}
    {busy ? "…" : message}
  </div>
{/if}

<style>
  div {
    display: flex;
    align-items: center;
    gap: 12px;
    margin-block: 8px;
    flex-wrap: wrap;
    color: var(--ink-soft);
  }
  .notice {
    justify-content: center;
    flex: none;
  }
</style>
