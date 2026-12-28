<!--
@component
A continuous bar for measured progress, or a moving marker while the total is unknown.
-->
<script lang="ts">
  import { formatPercent } from "$lib/i18n/format";

  interface Props {
    label: string;
    /** 0 to 1, or null if the amount of work is unknown. */
    done: number | null;
    paused?: boolean;
    stopped?: boolean;
  }
  let { label, done, paused = false, stopped = false }: Props = $props();
</script>

<div
  class={["track", { paused, stopped, complete: done === 1 }]}
  role="progressbar"
  aria-label={label}
  aria-valuemin="0"
  aria-valuemax="100"
  aria-valuenow={done === null ? undefined : done * 100}
  aria-valuetext={done === null ? undefined : formatPercent(done)}
>
  <div class={["fill", { unknown: done === null }]} style:width="{(done ?? 0.28) * 100}%"></div>
</div>

<style>
  .track {
    height: 9px;
    margin-inline: var(--margin);
    overflow: hidden;
    border-radius: 8px;
    background: var(--seam);
  }

  .fill {
    height: 100%;
    border-radius: inherit;
    background: var(--progress);
    transition: width var(--quick) linear;
  }

  .paused .fill {
    background: var(--ink-soft);
  }

  .complete .fill {
    background: var(--progress-complete);
    transition: none;
  }

  .stopped .fill {
    background: var(--safflower);
  }

  .unknown {
    position: relative;
    inset-inline-start: 36%;
  }

  @media (prefers-reduced-motion: no-preference) {
    .unknown {
      animation: travel 1.5s ease-in-out infinite alternate;
    }

    .paused .unknown,
    .stopped .unknown {
      animation-play-state: paused;
    }
  }

  @keyframes travel {
    from {
      inset-inline-start: 0;
    }
    to {
      inset-inline-start: 72%;
    }
  }

  @media (forced-colors: active) {
    .track {
      outline: 1px solid CanvasText;
    }

    .track .fill {
      background: Highlight;
    }
  }
</style>
