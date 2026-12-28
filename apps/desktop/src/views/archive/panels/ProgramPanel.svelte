<!--
@component
Somebody wants to open a file that is a program. It is not started without asking:
the panel says what it is and shows the real end of its name.
-->
<script lang="ts">
  import type { Row } from "$lib/api/types";
  import Button from "$lib/components/Button.svelte";
  import Panel from "$lib/components/Panel.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import { kindOf } from "$lib/kinds";
  import type { ArchiveState } from "../state.svelte";

  interface Props {
    archive: ArchiveState;
    row: Row;
    /** What the system calls such files. */
    type: string | null;
    onclose: () => void;
  }
  let { archive, row, type, onclose }: Props = $props();

  const end = $derived(/\.[^.]+$/.exec(row.name)?.[0] ?? row.name);
  const before = $derived(row.name.slice(0, row.name.length - end.length));
  /** "Invoice.pdf.exe": most systems hide the end and show a document. */
  const disguised = $derived(before.includes(".") && kindOf(before) !== "other");
</script>

<Panel
  title={t("archive.isProgram", { name: row.name })}
  main={{ label: t("archive.extractEverything"), run: () => archive.extractEverything() }}
  closeLabel={t("common.cancel")}
  closeAs="cross"
  {onclose}
>
  <p class="name" dir="auto"><bdi>{before}</bdi><strong>{end}</strong></p>
  {#if disguised}
    <p class="warning">{t("archive.isDisguised", { end })}</p>
  {:else if type}
    <p>{t("archive.isKind", { type, end })}</p>
  {/if}
  <p>{t("archive.programHint")}</p>
  {#snippet actions()}
    <Button onclick={() => archive.openEntry(row, true)}>{t("archive.runAnyway")}</Button>
  {/snippet}
</Panel>

<style>
  p {
    max-width: 640px;
    color: var(--ink-soft);
  }

  p + p {
    margin-top: 8px;
  }

  .name {
    font-family: var(--mono);
    color: var(--ink);
    overflow-wrap: anywhere;
  }

  .name strong,
  .warning {
    color: var(--safflower);
  }
</style>
