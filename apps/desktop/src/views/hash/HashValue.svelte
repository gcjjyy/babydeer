<!--
@component
A checksum in a list: a click copies all of it. If there is no room, the middle is
left out, because people compare the beginning and the end.
-->
<script lang="ts">
  import LongName from "$lib/components/LongName.svelte";
  import { confirmAt, tooltip } from "$lib/components/tips.svelte";
  import { t } from "$lib/i18n/index.svelte";

  interface Props {
    value: string | null | undefined;
    /** What it is, e.g. "Copy the SHA-256 checksum". */
    label: string;
    matching: boolean;
    oncopy: () => Promise<void>;
  }
  let { value, label, matching, oncopy }: Props = $props();

  let button: HTMLButtonElement | undefined = $state();

  async function copy() {
    await oncopy();
    if (button) confirmAt(t("hash.copied"), button);
  }
</script>

{#if value}
  <button
    type="button"
    tabindex="-1"
    class={{ matching }}
    onclick={copy}
    bind:this={button}
    {@attach tooltip(() => label)}
  >
    <span class="visually-hidden">{label}: </span><LongName name={value} keep={8} />
  </button>
{:else if value === null}
  <span>{t("hash.unreadable")}</span>
{/if}

<style>
  button {
    display: block;
    max-width: 100%;
    margin-inline: -4px;
    padding-inline: 4px;
    border-radius: var(--round-small);
    font: 12px/20px var(--mono);
    color: var(--ink);
  }

  button:hover {
    background: var(--hover);
  }

  .matching {
    font-weight: 600;
  }
</style>
