<!--
@component
Names the patches of a `Strip`, in the same order. Every name is a switch that
shows only files of this kind.
-->
<script lang="ts">
  import type { Snippet } from "svelte";
  import { KINDS, type Kind, type KindShare } from "$lib/api/types";
  import { formatPercent } from "$lib/i18n/format";
  import { t } from "$lib/i18n/index.svelte";
  import { describeKind } from "$lib/strip/describe";
  import { neverMoreThanAll, partsOf } from "$lib/strip/strip";
  import Patch from "./Patch.svelte";
  import { ifCutOff, tooltip } from "./tips.svelte";

  interface Props {
    shares: readonly KindShare[];
    chosen?: Kind | null;
    /** Called with null when the chosen kind is selected again. */
    onchoose?: (kind: Kind | null) => void;
    /** At the end, e.g. another way to show the files. */
    end?: Snippet;
  }
  let { shares, chosen = null, onchoose, end }: Props = $props();

  const present = $derived(
    KINDS.flatMap((kind) => shares.filter((share) => share.kind === kind && share.files > 0)),
  );
  const parts = $derived(neverMoreThanAll(partsOf(present)));

  /** Something that is there is never 0 %. */
  function percent(part: number): string {
    return part < 0.005 ? `<${formatPercent(0.01)}` : formatPercent(part);
  }
</script>

<div class="legend">
  <ul aria-label={t("common.kindsInside")}>
    {#each present as share, i (share.kind)}
      <li>
        <button
          type="button"
          aria-pressed={chosen === share.kind}
          aria-label={`${describeKind(share, shares)}, ${formatPercent(parts[i]!)}`}
          disabled={!onchoose}
          onclick={() => onchoose?.(chosen === share.kind ? null : share.kind)}
        >
          <Patch kind={share.kind} size={8} />
          <span {@attach tooltip(ifCutOff)}>{t(`kinds.${share.kind}`)}</span>
          <span class="part numbers">{percent(parts[i]!)}</span>
        </button>
      </li>
    {/each}
  </ul>
  {@render end?.()}
</div>

<style>
  .legend {
    display: flex;
    flex: none;
    align-items: center;
    justify-content: space-between;
    gap: 16px;
    height: 36px;
    padding-inline: calc(var(--margin) - 7px) var(--margin);
    font: var(--small);
    line-height: 24px;
    color: var(--ink-soft);
  }

  ul {
    display: flex;
    gap: 2px;
    min-width: 0;
  }

  li {
    min-width: 0;
  }

  button {
    display: flex;
    align-items: center;
    gap: 6px;
    max-width: 100%;
    height: 24px;
    padding-inline: 7px;
    border-radius: var(--round-small);
  }

  button:not(:disabled):hover {
    background: var(--hover);
    color: var(--ink);
  }

  button[aria-pressed="true"] {
    background: var(--chosen);
    color: var(--ink);
  }

  button:focus-visible {
    outline-offset: -2px;
  }

  button span {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  button .part {
    flex: none;
  }

  /* The strip above shows the shares as well. */
  @media (max-width: 759px) {
    ul {
      gap: 0;
    }

    button {
      gap: 4px;
      padding-inline: 5px;
    }

    button .part {
      display: none;
    }
  }
</style>
