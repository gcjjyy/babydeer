<!--
@component
The name of a row while it is being edited.
-->
<script lang="ts">
  import { onMount } from "svelte";
  import type { Row } from "$lib/api/types";
  import Patch from "$lib/components/Patch.svelte";
  import { hideTip, showTip } from "$lib/components/tips.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import { stem } from "$lib/paths";
  import type { ArchiveState } from "./state.svelte";

  interface Props {
    archive: ArchiveState;
    row: Row;
    /** Below a picture instead of next to the patch of its kind. */
    below?: boolean;
    ondone: () => void;
  }
  let { archive, row, below = false, ondone }: Props = $props();

  // svelte-ignore state_referenced_locally (the row does not change while it is edited)
  let name = $state(row.name);
  let input: HTMLInputElement;
  let finished = false;

  const reason = $derived(archive.whyNotName(name));
  const problem = $derived(reason && t(`archive.name_${reason}`));

  onMount(() => {
    input.focus();
    input.setSelectionRange(0, row.folder ? row.name.length : stem(row.name).length);
    return hideTip;
  });

  $effect(() => {
    if (problem) showTip(problem, input);
    else hideTip();
  });

  function finish(save: boolean) {
    if (finished) return;
    finished = true;
    if (save) void archive.finishRename(name);
    else archive.renaming = null;
    ondone();
  }
</script>

<span class={["rename", { below }]}>
  {#if below}
    <!-- The picture says what it is. -->
  {:else if row.folder}
    <span class="folder"></span>
  {:else}
    <Patch kind={row.kind} />
  {/if}
  <input
    type="text"
    aria-label={t("archive.newName")}
    aria-invalid={problem ? true : undefined}
    autocomplete="off"
    spellcheck="false"
    bind:value={name}
    bind:this={input}
    onkeydown={(event) => {
      event.stopPropagation();
      if (event.isComposing) return;
      if (event.key === "Escape") finish(false);
      else if (event.key === "Enter" && !problem) finish(true);
    }}
    onblur={() => finish(!problem)}
    onpointerdown={(event) => event.stopPropagation()}
    ondblclick={(event) => event.stopPropagation()}
  />
</span>
{#if problem}<span class="visually-hidden" role="alert">{problem}</span>{/if}

<style>
  .rename {
    display: flex;
    flex: 1;
    align-items: center;
    gap: 5px;
    min-width: 0;
    padding-inline-start: 3px;
  }

  .below {
    padding: 0;
  }

  .below input {
    text-align: center;
  }

  .folder {
    width: 10px;
  }

  input {
    flex: 1;
    min-width: 0;
    height: 24px;
    padding-inline: 5px;
    border: 0;
    border-radius: 4px;
    background: var(--paper);
    box-shadow: inset 0 0 0 2px var(--indigo);
    outline: none;
  }

  input[aria-invalid] {
    box-shadow: inset 0 0 0 2px var(--safflower);
  }
</style>
