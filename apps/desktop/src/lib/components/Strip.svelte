<!--
@component
What an archive consists of: one patch per kind, as wide as its share. Selecting
a patch filters by its kind. The legend below does the same for keyboards and
screen readers, so this is only for the mouse.
-->
<script lang="ts">
  import type { Kind, KindShare } from "$lib/api/types";
  import { describeKind } from "$lib/strip/describe";
  import { layOut } from "$lib/strip/strip";
  import { tooltip } from "./tips.svelte";

  interface Props {
    shares: readonly KindShare[];
    chosen?: Kind | null;
    /** Called with null when the chosen patch is selected again. */
    onchoose?: (kind: Kind | null) => void;
  }
  let { shares, chosen = null, onchoose }: Props = $props();

  let width = $state(0);
  const patches = $derived(layOut(shares, width));

  function describe(kind: Kind): string {
    return describeKind(
      shares.find((share) => share.kind === kind)!,
      shares,
    );
  }
</script>

<div class="strip" aria-hidden="true" bind:clientWidth={width}>
  {#each patches as patch (patch.kind)}
    <!-- svelte-ignore a11y_consider_explicit_label (hidden; the legend has the words) -->
    <button
      type="button"
      tabindex="-1"
      class={["patch", { faded: chosen && chosen !== patch.kind }]}
      style:width="{patch.width}px"
      style:--cloth="var(--{patch.kind})"
      disabled={!onchoose}
      onclick={() => onchoose?.(chosen === patch.kind ? null : patch.kind)}
      {@attach tooltip(() => describe(patch.kind))}
    >
    </button>
  {/each}
</div>

<style>
  .strip {
    display: flex;
    flex: none;
    gap: 3px;
    height: 16px;
    margin-inline: var(--margin);
    overflow: hidden;
  }

  /* Easier to hit than it looks. */
  button {
    flex: none;
    padding-block: 4px;
  }

  button::before {
    content: "";
    display: block;
    height: 8px;
    border-radius: 4px;
    background: var(--cloth);
    transition: background-color var(--quick);
  }

  button:not(:disabled):hover::before {
    filter: brightness(1.06);
  }

  .faded::before {
    background: color-mix(in oklab, var(--cloth) 30%, var(--mist));
  }

  @media (forced-colors: active) {
    button::before {
      forced-color-adjust: none;
    }
  }
</style>
