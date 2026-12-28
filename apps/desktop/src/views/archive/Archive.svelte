<!--
@component
An open archive: what is inside and where it goes.
-->
<script lang="ts">
  import { tick } from "svelte";
  import { getApp } from "$lib/app.svelte";
  import Choice from "$lib/components/Choice.svelte";
  import Frame from "$lib/components/Frame.svelte";
  import Legend from "$lib/components/Legend.svelte";
  import ProgressBar from "$lib/components/ProgressBar.svelte";
  import Strip from "$lib/components/Strip.svelte";
  import { formatSize } from "$lib/i18n/format";
  import { t } from "$lib/i18n/index.svelte";
  import JobStrip from "$lib/jobs/JobStrip.svelte";
  import { preferences } from "$lib/preferences.svelte";
  import { isAction, isModPressed } from "$lib/shortcuts";
  import Doorstep from "./ArchiveDoorstep.svelte";
  import FileList from "./FileList.svelte";
  import Folders from "./Folders.svelte";
  import Header from "./Header.svelte";
  import Notices from "./Notices.svelte";
  import PathRow from "./PathRow.svelte";
  import Preview from "./Preview.svelte";
  import type { ArchiveState } from "./state.svelte";
  import Unopened from "./Unopened.svelte";
  import Panels from "./panels/Panels.svelte";

  interface Props {
    archive: ArchiveState;
  }
  let { archive }: Props = $props();

  const { backend } = getApp();

  let search: HTMLInputElement | undefined = $state();
  let list: HTMLElement | undefined = $state();

  const content = $derived(archive.archive);
  const summary = $derived.by(() => {
    if (!content) return "";
    const files = t("common.files", { count: content.files });
    if (content.size === null) return files;
    return t("common.filesAndSize", { files, size: formatSize(content.size) });
  });

  // The keyboard belongs to the list as soon as there is one, and again when it
  // shows something else, however that was chosen.
  $effect(() => {
    void archive.list.arrival;
    if (archive.status !== "open" || archive.panel) return;
    const elsewhere = "input, textarea, [role=grid], [role=menu], [role=listbox], [role=tree]";
    if (!document.activeElement?.closest(elsewhere)) list?.focus({ preventScroll: true });
  });

  $effect(() =>
    backend.onDrop(({ phase, paths, x, y }) => {
      if (phase === "leave") {
        archive.drag = null;
        return;
      }
      const under = document.elementFromPoint(x, y)?.closest<HTMLElement>("[data-drop]");
      const folder = under?.dataset["drop"] ?? archive.folder;
      const dragged = paths.length > 0 ? paths : (archive.drag?.paths ?? []);
      archive.drag = phase === "drop" ? null : { paths: dragged, folder };
      if (phase === "drop") void archive.drop(dragged, folder);
    }),
  );

  $effect(() => backend.onEntryChanged((event) => archive.noteChange(event.archive, event.entry)));

  /** With the list that will be there in a moment. */
  function goToList() {
    void tick().then(() => list?.focus({ preventScroll: true }));
  }

  /** Text that is selected or typed is what is copied and pasted first. */
  function concernsFiles(): boolean {
    const typing = document.activeElement?.matches("input, textarea");
    return !typing && getSelection()?.isCollapsed !== false;
  }

  // On a Mac, the menu of the application takes ⌘C and ⌘V before the page sees the keys.
  // It asks whether there is something to copy or paste, then lets the page do it.
  $effect(() => {
    const controller = new AbortController();
    const listen = (name: string, action?: () => void) => {
      const listener = (event: Event) => {
        if (!concernsFiles()) return;
        event.preventDefault();
        action?.();
      };
      document.addEventListener(name, listener, { signal: controller.signal });
    };
    listen("beforecopy");
    listen("beforepaste");
    listen("copy", () => void archive.copy());
    listen("paste", () => void archive.paste());
    return () => controller.abort();
  });

  function onkeydown(event: KeyboardEvent) {
    if (event.defaultPrevented) return;
    const typing = (event.target as Element).matches?.("input, textarea");
    if (typing && !isModPressed(event)) return;

    if (isAction(event, "search")) {
      search?.focus();
      search?.select();
    } else if (isAction(event, "extract")) void archive.extract();
    else if (isAction(event, "add")) void archive.addFiles();
    else if (isAction(event, "remove")) archive.askDelete();
    else if (isAction(event, "rename")) archive.rename();
    else if (isAction(event, "test")) void archive.test();
    else if (isAction(event, "copy") && concernsFiles()) void archive.copy();
    else if (isAction(event, "paste") && concernsFiles()) void archive.paste();
    else if (isAction(event, "preview")) preferences.preview = !preferences.preview;
    else if (isAction(event, "folders")) {
      preferences.tree = !preferences.tree;
      if (!preferences.tree) goToList();
    } else if (isAction(event, "parent")) void archive.leave();
    else if (event.key === "Escape") archive.escape();
    else return;
    event.preventDefault();
  }
</script>

<svelte:window {onkeydown} />

{#snippet panel()}<Panels {archive} />{/snippet}

{#snippet view()}
  <div class="view">
    <Choice
      label={t("archive.view")}
      options={[
        { value: "list", label: t("archive.asList") },
        { value: "pictures", label: t("archive.asPictures") },
      ]}
      value={archive.asPictures ? "pictures" : "list"}
      onchange={(value) => {
        archive.asPictures = value === "pictures";
        // Whoever clicked goes on in the list; the keyboard stays where it is.
        if (!document.activeElement?.matches(":focus-visible")) goToList();
      }}
    />
  </div>
{/snippet}

<Frame
  panel={archive.panel || archive.job?.question ? panel : undefined}
  makeRoom={archive.status !== "open"}
>
  {#snippet header()}
    <Header {archive} {summary} bind:search ondone={goToList} />
  {/snippet}

  {#snippet strip()}
    {#if archive.job?.running}
      <JobStrip job={archive.job} />
    {:else if archive.status === "opening"}
      <div class="late">
        <ProgressBar label={t("archive.opening")} done={null} />
      </div>
    {:else if archive.status === "open" && content && content.files > 0}
      <Strip
        shares={content.kinds}
        chosen={archive.kind}
        onchoose={(kind) => archive.filter(kind)}
      />
      <Legend
        shares={content.kinds}
        chosen={archive.kind}
        onchoose={(kind) => archive.filter(kind)}
        end={archive.hasPictures ? view : undefined}
      />
    {/if}
  {/snippet}

  {#if archive.status === "open"}
    <PathRow {archive} ondone={goToList} />
    <Notices {archive} />
    <div class="content">
      {#if preferences.tree}<Folders {archive} ondone={goToList} />{/if}
      <FileList {archive} bind:element={list} />
      {#if preferences.preview}<Preview {archive} />{/if}
    </div>
  {:else}
    <Unopened {archive} />
  {/if}

  {#snippet doorstep()}<Doorstep {archive} />{/snippet}
</Frame>

<style>
  .late {
    padding-block: 8px;
  }

  .content {
    display: flex;
    flex: 1;
    min-height: 0;
  }

  .view :global(.segments label) {
    height: 24px;
    padding-inline: 10px;
  }
</style>
