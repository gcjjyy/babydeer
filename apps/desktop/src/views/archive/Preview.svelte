<!--
@component
The selected file: what it looks or sounds like, and everything that is known
about it. Without a selection, the archive itself.
-->
<script lang="ts">
  import { getApp } from "$lib/app.svelte";
  import type { Preview } from "$lib/api/types";
  import Fawn, { type Mood } from "$lib/components/Fawn.svelte";
  import Button from "$lib/components/Button.svelte";
  import Player from "$lib/components/Player.svelte";
  import { formatDate, formatNumber, formatPercent, formatSize } from "$lib/i18n/format";
  import { t, type Key } from "$lib/i18n/index.svelte";
  import type { ArchiveState } from "./state.svelte";

  interface Props {
    archive: ArchiveState;
  }
  let { archive }: Props = $props();

  const { backend } = getApp();

  /** Milliseconds a row has to stay selected before its content is read. */
  const PAUSE = 100;
  /** Milliseconds the previous picture may stay next to the name of another file. */
  const PATIENCE = 500;

  const selected = $derived(archive.selected);
  const row = $derived(selected.rows.length === 1 ? selected.rows[0]! : null);

  let content: Preview | null = $state.raw(null);

  // The previous picture stays for a moment until the next one is there, which
  // looks calmer than an empty space in between.
  $effect(() => {
    const id = archive.archive?.id;
    if (!row || row.folder || id === undefined) {
      content = null;
      return;
    }
    const { path } = row;
    let current = true;
    const outdated = setTimeout(() => (content = null), PATIENCE);
    const reading = setTimeout(async () => {
      const next = await backend.preview(id, path).catch((): Preview => {
        return { kind: "none", reason: "unknown-type" };
      });
      if (!current) return;
      clearTimeout(outdated);
      content = next;
    }, PAUSE);
    return () => {
      current = false;
      clearTimeout(outdated);
      clearTimeout(reading);
    };
  });

  const mood = $derived.by((): Mood => {
    const { job, drag } = archive;
    if (drag) return "curious";
    if (job?.paused) return "sleepy";
    if (!job?.result) return "calm";
    return job.result.outcome === "done" ? "happy" : "sad";
  });

  type Fact = [label: Key, value: string | null | false | undefined];

  const facts = $derived.by((): Fact[] => {
    if (row) {
      return [
        ["archive.fileCount", row.folder && formatNumber(row.files ?? 0)],
        ["archive.size", formatSize(row.size)],
        ["archive.packedSize", packed(row.size, row.packedSize)],
        ["archive.modified", formatDate(row.modified)],
        ["archive.kind", !row.folder && t(`kinds.${row.kind}`, { count: 1 })],
        ["archive.method", row.method],
        ["archive.checksum", row.checksum],
        ["archive.linkTarget", row.linkTarget],
        ["archive.comment", row.comment],
      ];
    }
    if (selected.rows.length > 0) {
      return [
        ["archive.fileCount", formatNumber(selected.files)],
        ["archive.size", formatSize(selected.size)],
      ];
    }
    const whole = archive.archive!;
    return [
      ["archive.format", whole.formatName],
      ["archive.fileCount", formatNumber(whole.files)],
      ["archive.size", formatSize(whole.size)],
      ["archive.packedSize", packed(whole.size, whole.packedSize)],
      ["archive.comment", whole.comment],
    ];
  });

  function packed(size: number | null, packedSize: number | null): string | null {
    if (packedSize === null) return null;
    if (!size) return formatSize(packedSize);
    const share = formatPercent(packedSize / size);
    return t("archive.packedShare", { size: formatSize(packedSize), share });
  }

  const title = $derived.by(() => {
    if (row) return row.name;
    if (selected.rows.length > 0) return t("common.selected", { count: selected.rows.length });
    // The name of the archive is at the top of the window already.
    return null;
  });
</script>

<aside aria-label={t("archive.preview")}>
  {#if content?.kind === "image"}
    <div class="picture"><img src={content.url} alt="" draggable="false" /></div>
  {:else if content?.kind === "video"}
    <!-- svelte-ignore a11y_media_has_caption (nobody but the file knows) -->
    <video src={content.url} controls></video>
  {:else if content?.kind === "text"}
    <!-- svelte-ignore a11y_no_noninteractive_tabindex (it can be scrolled) -->
    <pre class="selectable" tabindex="0" aria-label={t("archive.previewText")}>{content.text}</pre>
    {#if content.truncated}<p>{t("archive.previewClipped")}</p>{/if}
  {/if}
  {#if title}<h2 class="selectable"><bdi>{title}</bdi></h2>{/if}
  {#if content?.kind === "audio"}
    {#key content.url}<Player src={content.url} />{/key}
  {/if}
  <dl>
    {#each facts as [label, value] (label)}
      {#if value}
        <div>
          <dt>{t(label)}</dt>
          <dd class="selectable"><bdi>{value}</bdi></dd>
        </div>
      {/if}
    {/each}
  </dl>
  {#if content?.kind === "none" && content.reason !== "folder"}
    <p>{t(`archive.preview_${content.reason}`)}</p>
    {#if content.reason === "encrypted"}
      <Button onclick={() => archive.askPassword()}>{t("jobs.unlock")}</Button>
    {/if}
  {/if}
  <div class="perch">
    <div class="fawn"><Fawn pose="peeking" {mood} /></div>
  </div>
</aside>

<style>
  aside {
    display: flex;
    flex: none;
    flex-direction: column;
    width: 272px;
    margin-inline: 4px 12px;
    padding: 14px 14px 0;
    border-radius: var(--round-large) var(--round-large) 0 0;
    background: var(--mist);
    overflow: hidden auto;
  }

  /* The fawn looks over the doorstep if nothing else needs the room. */
  .perch {
    display: flex;
    flex: 1 0 16px;
    align-items: end;
    justify-content: end;
    container-type: size;
  }

  .fawn {
    display: none;
    width: 88px;
    margin-inline-end: 6px;
  }

  @container (min-height: 76px) {
    .fawn {
      display: block;
    }
  }

  @media (max-width: 759px) {
    aside {
      display: none;
    }
  }

  .picture {
    display: grid;
    flex: none;
    place-items: center;
    height: 164px;
    margin-bottom: 12px;
    border-radius: 12px;
    background: var(--paper);
    overflow: hidden;
  }

  img {
    max-width: 100%;
    max-height: 164px;
  }

  video {
    flex: none;
    border-radius: 12px;
    width: 100%;
    margin-bottom: 12px;
  }

  aside > :global(.player) {
    margin-bottom: 12px;
  }

  aside > :global(.button) {
    align-self: start;
    margin-top: 12px;
  }

  pre {
    flex: 0 1 240px;
    min-height: 96px;
    margin-bottom: 12px;
    padding: 8px 10px;
    border-radius: 12px;
    background: var(--paper);
    font: 11px/16px var(--mono);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    overflow: auto;
  }

  h2 {
    flex: none;
    margin-bottom: 8px;
    font: inherit;
    font-weight: 600;
    overflow-wrap: anywhere;
  }

  dl {
    flex: none;
    display: grid;
    gap: 4px;
  }

  dl > div {
    display: grid;
    grid-template-columns: 88px minmax(0, 1fr);
    gap: 8px;
  }

  dt,
  p {
    color: var(--ink-soft);
  }

  dd {
    margin: 0;
    font-variant-numeric: tabular-nums;
    overflow-wrap: anywhere;
  }

  p {
    margin-top: 12px;
  }
</style>
