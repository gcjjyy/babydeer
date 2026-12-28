<!--
@component
Where the files of the list are: the current folder, or what was searched for.
-->
<script lang="ts">
  import Glyph from "$lib/components/Glyph.svelte";
  import Breadcrumb from "$lib/components/Breadcrumb.svelte";
  import Button from "$lib/components/Button.svelte";
  import Choice from "$lib/components/Choice.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import { fileName } from "$lib/paths";
  import SearchFilters from "./SearchFilters.svelte";
  import type { ArchiveState } from "./state.svelte";

  interface Props {
    archive: ArchiveState;
    /** The user wants to go on in the list. */
    ondone: () => void;
  }
  let { archive, ondone }: Props = $props();

  const query = $derived(archive.query.trim() || archive.filters.content);
  const text = $derived.by(() => {
    if (!archive.searching) return "";
    const count = archive.list.length;
    const kind = archive.kind && t(`kinds.${archive.kind}`);
    if (kind && query) return t("archive.foundOfKind", { count, kind, query });
    if (kind) return t("archive.allOfKind", { count, kind });
    if (!query) return t("common.files", { count });
    return t("archive.found", { count, query });
  });
  /** The name of the archive is at the top of the window already. */
  const bare = $derived(!archive.searching && !archive.folder && !archive.archive?.inside?.length);
  /** Whoever clicked goes on in the list; the keyboard stays where it is. */
  function goOn() {
    if (!document.activeElement?.matches(":focus-visible")) ondone();
  }
</script>

{#if archive.showFilters}<SearchFilters {archive} />{/if}
<div class={["path", { bare }]}>
  <!-- Here from the beginning: screen readers only tell what changes in it. -->
  <p class={["numbers", { waiting: !text }]} role="status">
    {text}
    {#if text && archive.skipped}<span>
        {t("archive.searchSkipped", { count: archive.skipped })}
      </span>{/if}
  </p>
  {#if archive.searching}
    {#if archive.next !== null}
      <Button look="quiet" disabled={archive.loading} onclick={() => archive.moreResults()}>
        {t("archive.moreResults")}
      </Button>
    {/if}
    {#if archive.folder !== archive.archive?.startFolder && (query || archive.filtered)}
      <Choice
        label={t("archive.where")}
        options={[
          { value: "all", label: t("archive.wholeArchive") },
          { value: "here", label: fileName(archive.folder) },
        ]}
        value={archive.onlyHere ? "here" : "all"}
        onchange={(value) => {
          void archive.searchOnlyHere(value === "here");
          goOn();
        }}
      />
    {/if}
    <Button look="quiet" label={t("archive.showAll")} onclick={() => archive.leave()}>
      <Glyph name="close" />
    </Button>
  {:else if !bare}
    <Breadcrumb
      inside={archive.archive?.inside}
      root={archive.name}
      folder={archive.folder}
      target={archive.drag?.folder ?? null}
      onopen={(folder) => archive.enter(folder)}
    />
  {/if}
</div>

<style>
  .path {
    display: flex;
    flex: none;
    align-items: center;
    gap: 12px;
    height: 36px;
    padding-inline: var(--margin);
  }

  p {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    font-weight: 600;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  /* Only for what it will tell screen readers. */
  .bare {
    position: absolute;
  }

  .waiting {
    position: absolute;
  }

  span {
    font-weight: 400;
    color: var(--ink-soft);
  }

  .path :global(.segments label) {
    height: 24px;
    padding-inline: 10px;
  }

  .path :global(.button.icon) {
    width: 24px;
    height: 24px;
    margin-inline-end: -4px;
  }
</style>
