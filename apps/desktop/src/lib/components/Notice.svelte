<!--
@component
One line above the content that says something about it and offers one action.
-->
<script lang="ts">
  import Glyph from "./Glyph.svelte";
  import type { GlyphName } from "./glyphs";
  import { t } from "$lib/i18n/index.svelte";
  import Button from "./Button.svelte";
  import { ifCutOff, tooltip } from "./tips.svelte";

  interface Props {
    icon: GlyphName;
    text: string;
    /** What to do about it. Left out if there is no room. */
    detail?: string | undefined;
    /** Something is wrong, not just worth knowing. */
    alarming?: boolean;
    action?: { label: string; run: () => void };
    ondismiss?: () => void;
  }
  let { icon, text, detail, alarming = false, action, ondismiss }: Props = $props();
</script>

<div class={["notice", { alarming }]}>
  <Glyph name={icon} />
  <p {@attach tooltip(ifCutOff)}>
    {text}
    {#if detail}<span>{detail}</span>{/if}
  </p>
  {#if action}<button type="button" class="action" onclick={action.run}>{action.label}</button>{/if}
  {#if ondismiss}
    <Button look="quiet" label={t("common.dismiss")} onclick={ondismiss}>
      <Glyph name="close" />
    </Button>
  {/if}
</div>

<style>
  .notice {
    display: flex;
    flex: none;
    align-items: center;
    gap: 8px;
    height: 36px;
    padding-inline: var(--margin);
    border-top: 1px solid var(--seam);
    background: var(--paper);
  }

  .notice > :global(svg) {
    color: var(--ink-soft);
  }

  .alarming > :global(svg) {
    color: var(--safflower);
  }

  p {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  span {
    color: var(--ink-soft);
  }

  .action {
    flex: none;
    height: 24px;
    padding-inline: 8px;
    border-radius: 4px;
    color: var(--indigo);
    font-weight: 600;
  }

  .action:hover {
    background: var(--hover);
  }

  .notice :global(.button) {
    width: 24px;
    height: 24px;
    margin-inline: auto -4px;
  }
</style>
