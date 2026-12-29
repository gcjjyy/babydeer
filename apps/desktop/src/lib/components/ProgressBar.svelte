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

  const glide = $derived(!paused && !stopped && done !== null && done > 0);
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
      <div class={["walker slide", { glide }]} style:--offset="{done * 100}%">
        <div class="face"><Fawn pose="face" {mood} /></div>
      </div>
    {/if}
  </div>
{/if}
<div
  class={["track", { paused, stopped }]}
  role="progressbar"
  aria-label={label}
  aria-valuemin="0"
  aria-valuemax="100"
  aria-valuenow={done === null ? undefined : done * 100}
  aria-valuetext={done === null ? undefined : formatPercent(done)}
>
  {#if done === null}
    <div class="fill unknown"></div>
  {:else}
    <div class={["fill slide", { glide }]} style:--offset="{(done - 1) * 100}%"></div>
  {/if}
</div>

<style>
  .way {
    --face: 48px;
    position: relative;
    height: 32px;
    margin-inline: var(--margin);
    overflow-x: clip;
  }

  /* The walker is as wide as the distance the face can travel. */
  .walker {
    position: absolute;
    bottom: -4px;
    inset-inline: 0 var(--face);
  }

  .face {
    width: var(--face);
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
  }

  /* Slide a full bar through the track to keep its rounded end without
     laying out the bar or the face on every frame. */
  .slide {
    transform: translateX(var(--offset));
    transition: none;
  }

  :global([dir="rtl"]) .slide {
    transform: translateX(calc(-1 * var(--offset)));
  }

  .paused .fill {
    background: var(--ink-soft);
  }

  .stopped .fill {
    background: var(--safflower);
  }

  .unknown {
    width: 28%;
    margin-inline: auto;
  }

  @media (prefers-reduced-motion: no-preference) {
    .glide {
      transition: transform var(--quick) linear;
    }

    .unknown {
      animation: travel 1.5s ease-in-out infinite alternate;
    }

    :global([dir="rtl"]) .unknown {
      animation-direction: alternate-reverse;
    }

    .paused .unknown,
    .stopped .unknown {
      animation-play-state: paused;
    }
  }

  @keyframes travel {
    /* 36% of the track on either side of the 28% marker. */
    from {
      transform: translateX(calc(-100% * 36 / 28));
    }
    to {
      transform: translateX(calc(100% * 36 / 28));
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
