<!--
@component
The window: header, strip, content, doorstep. A `panel` rises from the doorstep
and covers it; the rest stays visible and usable.
-->
<script lang="ts">
  import type { Snippet } from "svelte";

  interface Props {
    /** 56 px. */
    header?: Snippet;
    /** Strip and legend, or anything else between header and content. */
    strip?: Snippet | undefined;
    children: Snippet;
    doorstep?: Snippet | undefined;
    /** Only while there is one: it covers the doorstep. */
    panel?: Snippet | undefined;
    /** The panel takes its own room instead of covering the content. */
    makeRoom?: boolean;
    /** Makes everything but the panel a form, whose main button Enter presses. */
    onsubmit?: () => void;
  }
  let { header, strip, children, doorstep, panel, makeRoom = false, onsubmit }: Props = $props();
</script>

<div class={["frame", { "make-room": makeRoom }]}>
  {#if onsubmit}
    <form
      onsubmit={(event) => {
        event.preventDefault();
        onsubmit();
      }}
    >
      {@render window()}
    </form>
  {:else}
    {@render window()}
  {/if}
  {@render panel?.()}
</div>

{#snippet window()}
  {#if header}<header>{@render header()}</header>{/if}
  <main>
    {@render strip?.()}
    {@render children()}
  </main>
  {#if doorstep && !(panel && makeRoom)}
    <footer inert={panel !== undefined}>{@render doorstep()}</footer>
  {/if}
{/snippet}

<style>
  .frame {
    position: relative;
    display: flex;
    flex-direction: column;
    height: 100%;
    overflow: hidden;
  }

  form {
    display: contents;
  }

  header {
    display: flex;
    flex: none;
    align-items: center;
    gap: 8px;
    height: 56px;
    padding-inline: 12px;
  }

  main {
    display: flex;
    flex: 1;
    flex-direction: column;
    min-height: 0;
  }

  footer {
    flex: none;
  }

  .make-room > :global([role="dialog"]) {
    position: relative;
  }
</style>
