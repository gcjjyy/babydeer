<!--
@component
A button. `main` is for the one main action of a view, `quiet` for toolbars.
With a `label` it shows only an icon, and its label appears as a tooltip.
-->
<script lang="ts">
  import type { Snippet } from "svelte";
  import type { HTMLButtonAttributes } from "svelte/elements";
  import { tooltip } from "./tips.svelte";

  interface Props extends HTMLButtonAttributes {
    look?: "plain" | "main" | "danger" | "quiet";
    /** Name of a button that shows only an icon. */
    label?: string;
    /** Shortcut mentioned in the tooltip. */
    keys?: string;
    large?: boolean;
    children: Snippet;
  }
  let {
    look = "plain",
    label,
    keys,
    large = false,
    children,
    onkeydown,
    ...rest
  }: Props = $props();
</script>

<!-- Holding Enter must not press the button that takes the place of this one. -->
<button
  type="button"
  aria-label={label}
  {...rest}
  onkeydown={(event) => {
    if (event.repeat && event.key === "Enter") event.preventDefault();
    onkeydown?.(event);
  }}
  class={["button", look, { icon: label !== undefined, large }, rest.class]}
  {@attach label !== undefined && tooltip(() => label, keys)}
>
  {@render children()}
</button>

<style>
  .button {
    display: inline-flex;
    flex: none;
    align-items: center;
    justify-content: center;
    gap: 6px;
    height: var(--row);
    padding-inline: 12px;
    border: 1px solid var(--edge-soft);
    border-radius: var(--round);
    background: var(--paper);
    font-weight: 500;
    white-space: nowrap;
    transition: background-color var(--quick);
  }

  .button:hover {
    background: linear-gradient(var(--hover), var(--hover)) var(--paper);
  }

  .button:active {
    background: linear-gradient(var(--pressed), var(--pressed)) var(--paper);
  }

  .main {
    border-color: transparent;
    background: var(--main);
    color: var(--on-main);
    font-weight: 600;
  }

  .main:hover,
  .main:active {
    background: var(--main-hover);
  }

  .danger {
    border-color: transparent;
    background: var(--danger);
    color: var(--on-danger);
    font-weight: 600;
  }

  .danger:hover,
  .danger:active {
    background: var(--danger-hover);
  }

  .quiet {
    border-color: transparent;
    background: none;
  }

  .quiet:hover,
  .quiet:global([aria-expanded="true"]) {
    background: var(--hover);
  }

  .quiet:active,
  .quiet[aria-pressed="true"] {
    background: var(--pressed);
  }

  .large {
    height: 40px;
    padding-inline: 20px;
  }

  .icon {
    width: var(--row);
    padding: 0;
  }

  .button:disabled {
    border-color: var(--seam);
    background: none;
    color: var(--ink-soft);
    opacity: 0.6;
  }

  .quiet:disabled {
    border-color: transparent;
  }
</style>
