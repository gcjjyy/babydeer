<!--
@component
Plays a sound: a button, how far it is, and how long it takes. The controls of
browsers look different everywhere and follow neither theme.
-->
<script lang="ts">
  import Glyph from "./Glyph.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import Button from "./Button.svelte";

  interface Props {
    src: string;
  }
  let { src }: Props = $props();

  let paused = $state(true);
  let time = $state(0);
  let duration = $state(0);

  const length = $derived(Number.isFinite(duration) ? duration : 0);

  /** `1:05` */
  function clock(seconds: number): string {
    const whole = Math.floor(seconds);
    return `${Math.floor(whole / 60)}:${String(whole % 60).padStart(2, "0")}`;
  }
</script>

<!-- Time runs from left to right in all languages. -->
<div class="player numbers" dir="ltr">
  <audio {src} preload="metadata" bind:paused bind:currentTime={time} bind:duration></audio>
  <Button label={t(paused ? "common.play" : "common.pause")} onclick={() => (paused = !paused)}>
    {#if paused}<Glyph name="play" />{:else}<Glyph name="pause" />{/if}
  </Button>
  <input
    type="range"
    min="0"
    max={length}
    step="any"
    aria-label={t("common.position")}
    aria-valuetext={clock(time)}
    style:--done="{length ? (time / length) * 100 : 0}%"
    bind:value={time}
  />
  <span>{clock(time)} / {clock(length)}</span>
</div>

<style>
  .player {
    display: flex;
    flex: none;
    align-items: center;
    gap: 10px;
  }

  input {
    flex: 1;
    min-width: 0;
    height: 24px;
    margin: 0;
    appearance: none;
    background: none;
    cursor: default;
  }

  input::-webkit-slider-runnable-track {
    height: 4px;
    border-radius: 2px;
    background: linear-gradient(var(--audio), var(--audio)) no-repeat 0 / var(--done) var(--seam);
  }

  input::-webkit-slider-thumb {
    width: 12px;
    height: 12px;
    margin-top: -4px;
    border-radius: 50%;
    appearance: none;
    background: var(--ink);
  }

  input:focus-visible {
    border-radius: var(--round-small);
    outline-offset: 0;
  }

  span {
    flex: none;
    font: var(--small);
    color: var(--ink-soft);
  }
</style>
