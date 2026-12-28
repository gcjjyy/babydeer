<script lang="ts">
  import { getApp } from "$lib/app.svelte";
  import Button from "$lib/components/Button.svelte";
  import Panel from "$lib/components/Panel.svelte";
  import { encodingName } from "$lib/encodings";
  import { formatNumber, formatPercent, formatSize } from "$lib/i18n/format";
  import { t, type Key } from "$lib/i18n/index.svelte";
  import type { ArchiveState } from "../state.svelte";

  interface Props {
    archive: ArchiveState;
    onclose: () => void;
  }
  let { archive, onclose }: Props = $props();

  const { backend } = getApp();

  const facts = $derived.by((): [Key, string][] => {
    const a = archive.archive!;
    const packed = formatSize(a.packedSize);
    const share = a.size ? formatPercent(a.packedSize / a.size) : null;
    const encryption = !a.encrypted
      ? "archive.notEncrypted"
      : a.namesEncrypted
        ? "archive.namesEncrypted"
        : "archive.contentEncrypted";
    const several = a.volumes.length > 1;
    return [
      ["archive.format", a.formatName],
      ["archive.method", a.methods.join(", ")],
      ["archive.fileCount", formatNumber(a.files)],
      ["archive.folderCount", formatNumber(a.folders)],
      ...(a.size === null ? [] : [["archive.size", formatSize(a.size)] as [Key, string]]),
      ["archive.packedSize", share ? t("archive.packedShare", { size: packed, share }) : packed],
      ["archive.encryption", t(encryption)],
      ["archive.solid", t(a.solid ? "common.yes" : "common.no")],
      ["archive.encodingName", encodingName(a.encoding ?? "utf-8")],
      ...(several ? [["archive.volumes", formatNumber(a.volumes.length)] as [Key, string]] : []),
    ];
  });
</script>

<Panel title={archive.name} {onclose}>
  <dl class="numbers">
    {#each facts as [label, value] (label)}
      <div>
        <dt>{t(label)}</dt>
        <dd class="selectable"><bdi>{value}</bdi></dd>
      </div>
    {/each}
  </dl>
  <p class="selectable"><bdi>{archive.path}</bdi></p>
  {#snippet actions()}
    <Button onclick={() => backend.reveal(archive.path)}>{t("jobs.showInFolder")}</Button>
  {/snippet}
</Panel>

<style>
  /* Fills the first column, then the second. */
  dl {
    columns: 2;
    column-gap: 32px;
    max-width: 720px;
  }

  div {
    display: grid;
    grid-template-columns: 144px minmax(0, 1fr);
    gap: 8px;
    padding-block: 2px;
    break-inside: avoid;
  }

  dt,
  p {
    color: var(--ink-soft);
  }

  dd {
    margin: 0;
  }

  p {
    margin-top: 12px;
    overflow-wrap: anywhere;
  }
</style>
