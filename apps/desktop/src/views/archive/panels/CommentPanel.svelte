<script lang="ts">
  import Panel from "$lib/components/Panel.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import type { ArchiveState } from "../state.svelte";

  interface Props {
    archive: ArchiveState;
    onclose: () => void;
  }
  let { archive, onclose }: Props = $props();

  // svelte-ignore state_referenced_locally (it is edited from here on)
  let text = $state(archive.archive?.comment ?? "");
  const editable = $derived(archive.archive!.canComment);
</script>

<Panel
  title={t("archive.comment")}
  main={editable
    ? { label: t("archive.saveComment"), run: () => archive.saveComment(text) }
    : undefined}
  closeLabel={editable ? t("common.cancel") : t("common.close")}
  {onclose}
>
  <textarea
    rows="4"
    aria-label={t("archive.comment")}
    readonly={!editable}
    data-autofocus
    bind:value={text}></textarea>
</Panel>

<style>
  textarea {
    display: block;
    width: min(100%, 640px);
    padding: 6px 10px;
    border: 1px solid var(--edge);
    border-radius: var(--round);
    background: var(--paper);
    resize: vertical;
  }

  textarea:focus {
    border-color: var(--forest);
    box-shadow: 0 0 0 1px var(--forest);
    outline: none;
  }
</style>
