<!--
@component
A continuous bar for measured progress, or a moving marker while the total is unknown.
-->
<script lang="ts">
  import { formatPercent } from "$lib/i18n/format";
  import Fawn, { type Mood } from "./Fawn.svelte";

  interface Props {
    label: string;
    /** 0 to 1, or null if the amount of work is unknown. */
    done: number | null;
    paused?: boolean;
    stopped?: boolean;
    /** The fawn walks along on top of the bar. */
    fawn?: boolean;
  }
  let { label, done, paused = false, stopped = false, fawn = false }: Props = $props();

  const mood = $derived.by((): Mood => {
    if (stopped) return "sad";
    if (done === 1) return "happy";
    return paused ? "sleepy" : "calm";
  });
</script>

{#if fawn}
  <div class="way">
    <!-- Without a total there is no place to be at. -->
    {#if done !== null}
      <div class="fawn" style:inset-inline-start="{done * 100}%"><Fawn pose="face" {mood} /></div>
    {/if}
  </div>
{/if}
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
  /* As wide as the places the middle of the fawn can be at. */
  .way {
    position: relative;
    height: 32px;
    margin-inline: calc(var(--margin) + 24px);
  }

  /* Its chin is behind the bar. */
  .fawn {
    position: absolute;
    bottom: -4px;
    width: 48px;
    margin-inline-start: -24px;
    transition: inset-inline-start var(--quick) linear;
  }

  .track {
    position: relative;
    height: 10px;
    margin-inline: var(--margin);
    overflow: hidden;
    border-radius: 5px;
    background: light-dark(#e1eae5, #33413c);
  }

  .fill {
    height: 100%;
    border-radius: inherit;
    background: var(--forest);
    transition: width var(--quick) linear;
  }

  .paused .fill {
    background: var(--ink-soft);
  }

  .complete .fill {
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
