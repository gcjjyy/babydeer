<!--
@component
The window: shows the current view and takes care of everything that is the same
in all of them.
-->
<script lang="ts">
  import { setApp, type App } from "$lib/app.svelte";
  import Menu from "$lib/components/Menu.svelte";
  import Tooltip from "$lib/components/Tooltip.svelte";
  import { formatPercent } from "$lib/i18n/format";
  import { language, t } from "$lib/i18n/index.svelte";
  import { direction } from "$lib/i18n/language";
  import { currentJob } from "$lib/jobs/job.svelte";

  import { isAction } from "$lib/shortcuts";
  import ClosePanel from "./panels/ClosePanel.svelte";
  import UnsavedPanel from "./panels/UnsavedPanel.svelte";
  import Archive from "./views/archive/Archive.svelte";
  import Create from "./views/create/Create.svelte";
  import Hash from "./views/hash/Hash.svelte";
  import Queue from "./views/queue/Queue.svelte";
  import Settings from "./views/settings/Settings.svelte";
  import Updates from "./views/settings/Updates.svelte";
  import Setup from "./views/setup/Setup.svelte";
  import Start from "./views/start/Start.svelte";
  import Task from "./views/task/Task.svelte";

  interface Props {
    app: App;
  }
  // svelte-ignore state_referenced_locally (there is only one)
  let { app }: Props = $props();

  // svelte-ignore state_referenced_locally
  setApp(app);

  const view = $derived(app.view);

  $effect.pre(() => {
    const root = document.documentElement;
    root.lang = language();
    root.dataset["accent"] = app.settings.accent;
    root.dir = direction(language());
    if (app.settings.theme === "system") delete root.dataset["theme"];
    else root.dataset["theme"] = app.settings.theme;
  });

  const job = $derived(currentJob());

  const title = $derived.by(() => {
    if (job && job.done !== null) {
      return t("jobs.windowTitle", { percent: formatPercent(job.done), name: job.name });
    }
    return view.name === "archive" ? view.archive.name : t("common.appName");
  });
  $effect(() => void app.backend.setTitle(title));

  // The job may end while the window asks about it.
  $effect(() => {
    if (!job && !app.unsaved) app.closing = false;
  });

  function onkeydown(event: KeyboardEvent) {
    if (event.defaultPrevented) return;
    // Setup and the small window of a job are there for nothing else.
    const free = view.name !== "setup" && view.name !== "task";
    if (isAction(event, "newWindow")) void app.backend.newWindow({ kind: "home" });
    else if (isAction(event, "closeWindow")) app.close();
    else if (free && isAction(event, "open")) void app.chooseArchive();
    else if (free && isAction(event, "create")) void app.chooseFilesToCompress();
    else if (free && isAction(event, "settings")) app.follow({ kind: "settings", page: null });
    else return;
    event.preventDefault();
  }

  /**
   * In a browser, a click on the background takes the keyboard away from whatever
   * had it, in a window it does not. Somebody who is typing is done then, though.
   */
  function onmousedown(event: MouseEvent) {
    const used = "button, input, textarea, label, video, .selectable, [role=grid], [role=menu]";
    const typing = document.activeElement?.matches("input, textarea");
    if (!typing && !(event.target as Element).closest(used)) event.preventDefault();
  }
</script>

<svelte:window {onkeydown} {onmousedown} />

<!-- A new archive gets a new view: nothing of the last one may stay behind. -->
{#key view}
  {#if view.name === "start"}
    <Start archives={view.archives} extractTo={view.extractTo}>
      {#snippet updates()}<Updates {app} />{/snippet}
    </Start>
  {:else if view.name === "queue"}
    <Queue />
  {:else if view.name === "archive"}
    <Archive archive={view.archive} />
  {:else if view.name === "create"}
    <Create inputs={view.inputs} />
  {:else if view.name === "convert"}
    <Create inputs={view.archives} converting />
  {:else if view.name === "hash"}
    <Hash source={view.source} />
  {:else if view.name === "settings"}
    <Settings page={view.page} />
  {:else if view.name === "setup"}
    <Setup />
  {:else}
    <Task request={view.request} />
  {/if}
{/key}

{#if app.closing && job}
  <ClosePanel {job} />
{:else if app.closing && app.unsaved}
  <UnsavedPanel />
{/if}
<Menu />
<Tooltip />
