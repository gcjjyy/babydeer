<!--
@component
The bar at the bottom of every view: what will happen, secondary buttons, and
the one main button. The main button stays the same element whatever it says, so
the focus stays on it when "Extract" turns into "Cancel".
-->
<script lang="ts" module>
  export interface MainAction {
    label: string;
    run: () => void;
    look?: "main" | "danger" | "plain";
    keys?: string;
    disabled?: boolean;
  }
</script>

<script lang="ts">
  import type { Snippet } from "svelte";
  import Button from "./Button.svelte";

  interface Props {
    main?: MainAction | undefined;
    /** Secondary buttons. */
    actions?: Snippet | undefined;
    /** The main button submits the form around it instead of calling `run`. */
    submit?: boolean;
    /** What will happen, is happening, or has happened. */
    children?: Snippet | undefined;
  }
  let { main, actions, submit = false, children }: Props = $props();
</script>

<div class="doorstep">
  <div class="content">{@render children?.()}</div>
  <div class="actions">
    {@render actions?.()}
    {#if main}
      <!-- A double click on "Extract" is one click too many for "Cancel". -->
      <Button
        large
        look={main.look ?? "main"}
        type={submit ? "submit" : "button"}
        disabled={main.disabled ?? false}
        onclick={submit ? undefined : (event) => event.detail < 2 && main.run()}
      >
        {main.label}
      </Button>
    {/if}
  </div>
</div>

<style>
  .doorstep {
    display: flex;
    flex: none;
    align-items: center;
    gap: 16px;
    height: 64px;
    padding-inline: var(--margin);
    border-top: 1px solid var(--seam);
    background: var(--paper);
  }

  .content {
    display: flex;
    flex: 1;
    align-items: center;
    gap: 8px;
    min-width: 0;
  }

  /* Its text is aligned with everything else at the edge of the window. */
  .content > :global(.quiet:first-child) {
    margin-inline-start: -12px;
  }

  .actions {
    display: flex;
    flex: none;
    align-items: center;
    gap: 8px;
  }

  .actions :global(.button:not(.main, .danger)) {
    height: 44px;
    padding-inline: 18px;
    border-radius: 14px;
  }
</style>
