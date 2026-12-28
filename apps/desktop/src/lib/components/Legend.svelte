<!--
@component
Names the patches of a `Strip`, in the same order. Every name is a switch that
shows only files of this kind.
-->
<script lang="ts">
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
    /** At the end if there is room, usually the total. */
    summary?: string;
  }
  let { shares, chosen = null, onchoose, summary }: Props = $props();

  const present = $derived(
    KINDS.flatMap((kind) => shares.filter((share) => share.kind === kind && share.files > 0)),
  );
  const parts = $derived(neverMoreThanAll(partsOf(present)));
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
        </button>
      </li>
    {/each}
  </ul>
  {#if summary}<p class="numbers">{summary}</p>{/if}
</div>

<style>
  .legend {
    display: flex;
    flex: none;
    flex-wrap: wrap;
    justify-content: space-between;
    gap: 0 16px;
    height: 24px;
    padding-inline: calc(var(--margin) - 6px) var(--margin);
    overflow: hidden;
    font: var(--small);
    line-height: 24px;
    color: var(--ink-soft);
  }

  ul {
    display: flex;
    gap: 4px;
    min-width: 0;
    max-width: 100%;
  }

  li {
    min-width: 0;
  }

  button {
    display: flex;
    align-items: center;
    gap: 6px;
    max-width: 100%;
    height: 20px;
    margin-block: 2px;
    padding-inline: 6px;
    border-radius: 4px;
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

  p {
    white-space: nowrap;
  }
</style>
