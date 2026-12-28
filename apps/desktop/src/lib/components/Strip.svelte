<!--
@component
What an archive consists of: one patch per kind, as wide as its share. Selecting
a patch filters by its kind. The legend below does the same for keyboards and
screen readers, so this is only for the mouse.
-->
<script lang="ts">
  import type { Kind, KindShare } from "$lib/api/types";
  import { formatPercent } from "$lib/i18n/format";
  import { describeKind } from "$lib/strip/describe";
  import { layOut, neverMoreThanAll } from "$lib/strip/strip";
  import { tooltip } from "./tips.svelte";

  interface Props {
    shares: readonly KindShare[];
    chosen?: Kind | null;
    /** Called with null when the chosen patch is selected again. */
    onchoose?: (kind: Kind | null) => void;
  }
  let { shares, chosen = null, onchoose }: Props = $props();

  /** Narrower patches have no room for a number. */
  const LABEL = 48;

  let width = $state(0);
  const patches = $derived(layOut(shares, width));
  const numbers = $derived(neverMoreThanAll(patches.map((patch) => patch.share)));

  function describe(kind: Kind): string {
    return describeKind(
      shares.find((share) => share.kind === kind)!,
      shares,
    );
  }
</script>

<div class="strip" aria-hidden="true" bind:clientWidth={width}>
  {#each patches as patch, i (patch.kind)}
    <button
      type="button"
      tabindex="-1"
      class={["patch", { faded: chosen && chosen !== patch.kind }]}
      style:width="{patch.width}px"
      style:--cloth="var(--{patch.kind})"
      style:color="var(--on-{patch.kind})"
      disabled={!onchoose}
      onclick={() => onchoose?.(chosen === patch.kind ? null : patch.kind)}
      {@attach tooltip(() => describe(patch.kind))}
    >
      {#if patch.width >= LABEL}<span>{formatPercent(numbers[i]!)}</span>{/if}
    </button>
  {/each}
</div>

<style>
  .strip {
    display: flex;
    flex: none;
    gap: 2px;
    height: 28px;
    overflow: hidden;
  }

  button {
    flex: none;
    background: var(--cloth);
    font: var(--small);
    font-weight: 600;
    font-variant-numeric: tabular-nums;
    text-align: center;
    white-space: nowrap;
    transition: background-color var(--quick);
  }

  /* The first number stands where all other text begins. */
  button:first-child {
    text-align: start;
  }

  button:first-child span {
    padding-inline-start: var(--margin);
  }

  button:not(:disabled):hover {
    filter: brightness(1.08);
  }

  .faded {
    background: color-mix(in oklab, var(--cloth) 30%, var(--ramie));
  }

  .faded span {
    visibility: hidden;
  }
</style>
