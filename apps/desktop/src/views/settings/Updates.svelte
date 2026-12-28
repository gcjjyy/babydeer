<script module lang="ts">
  let startupCheck: Promise<string | null> | undefined;
</script>

<script lang="ts">
  import { automaticUpdate } from "./automatic";
  import { isBusy } from "$lib/jobs/job.svelte";
  import { onMount } from "svelte";
  import type { App } from "$lib/app.svelte";
  import Button from "$lib/components/Button.svelte";
  import { t } from "$lib/i18n/index.svelte";

  let { app, manual = false }: { app: App; manual?: boolean } = $props();
  let busy = $state(false);
  let version: string | null = $state(null);
  let message = $state("");
  let seconds = $state(0);
  let stop: (() => void) | undefined;
  async function check(install: boolean) {
    if (busy) return;
    busy = true;
    message = "";
    try {
      const result = app.backend.checkUpdate(install ? "install" : "check");
      if (!install) startupCheck = result;
      version = await result;
      if (!version) message = t("settings.latest");
    } catch {
      message = t("settings.updateError");
    } finally {
      busy = false;
    }
  }
  function cancel() {
    stop?.();
    seconds = 0;
  }

  onMount(() => {
    if (manual || !app.settings.checkUpdates) return;
    const idle = () =>
      !document.hidden &&
      app.view.name === "start" &&
      !isBusy() &&
      !app.unsaved &&
      !app.closing &&
      !app.queue.active &&
      !app.queue.waiting.length &&
      !app.queue.retryCount &&
      app.settings.checkUpdates &&
      app.settings.autoInstallUpdates;
    function start() {
      // Native windows can be hidden until the first paint.
      if (document.hidden) {
        cancel();
        return;
      }
      if (!startupCheck && idle() && app.startup.intent.kind === "home") {
        const update = automaticUpdate(
          app.backend,
          idle,
          (next, left) => {
            version = next;
            seconds = left;
          },
          () => (message = t("settings.updateError")),
        );
        startupCheck = update.result;
        stop = update.cancel;
        // In particular a native file chooser can keep the start page mounted.
        window.addEventListener("pointerdown", cancel, true);
        window.addEventListener("keydown", cancel, true);
        window.addEventListener("blur", cancel);
      }
      startupCheck ??= app.backend.checkUpdate("check");
      void startupCheck
        .then((available) => (version = available))
        .catch(() => {
          if (stop) message = t("settings.updateError");
        });
    }
    document.addEventListener("visibilitychange", start);
    start();
    return () => {
      document.removeEventListener("visibilitychange", start);
      window.removeEventListener("pointerdown", cancel, true);
      window.removeEventListener("keydown", cancel, true);
      window.removeEventListener("blur", cancel);
      stop?.();
    };
  });
</script>

{#if manual || version || message}
  <div class={{ notice: !manual }} role="status" aria-busy={busy}>
    {#if version && seconds > 0}
      {t("settings.updateSoon", { version, seconds })}
      <Button onclick={cancel}>{t("common.cancel")}</Button>
    {:else if version}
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
