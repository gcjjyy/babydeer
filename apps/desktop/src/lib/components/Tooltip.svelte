<!--
@component
Draws the tooltip; the window has one of these. The text is read by screen
readers from the element itself, so it is hidden from them here.
-->
<script lang="ts">
  import { place } from "./place";
  import { currentTip, hideTip, type Tip } from "./tips.svelte";

  const tip = $derived(currentTip());

  function next(to: Tip) {
    return (element: HTMLElement) => {
      const { x, y } = place(
        to.anchor.getBoundingClientRect(),
        element.getBoundingClientRect(),
        { width: innerWidth, height: innerHeight },
        { prefer: "below", align: "center", gap: 6 },
      );
      element.style.translate = `${x}px ${y}px`;
    };
  }
</script>

<svelte:window onblur={hideTip} onscrollcapture={hideTip} />

<div class="visually-hidden" aria-live="polite">{tip?.spoken ? tip.text : ""}</div>
{#if tip}
  <div class="tooltip" aria-hidden="true" {@attach next(tip)}>
    <bdi>{tip.text}</bdi>
    {#if tip.keys}<kbd>{tip.keys}</kbd>{/if}
  </div>
{/if}

<style>
  .tooltip {
    position: fixed;
    z-index: 3;
    top: 0;
    left: 0;
    display: flex;
    gap: 10px;
    max-width: min(480px, calc(100vw - 16px));
    padding: 4px 8px;
    border-radius: var(--round-small);
    background: var(--ink);
    color: var(--paper);
    font: var(--small);
    overflow-wrap: anywhere;
    pointer-events: none;
  }

  kbd {
    flex: none;
    font: inherit;
    opacity: 0.75;
  }
</style>
