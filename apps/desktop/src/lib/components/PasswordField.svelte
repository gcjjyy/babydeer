<!--
@component
A field for a password with a button that makes it readable.
-->
<script lang="ts">
  import type { ComponentProps } from "svelte";
  import { t } from "$lib/i18n/index.svelte";
  import Field from "./Field.svelte";

  type Props = Omit<ComponentProps<typeof Field>, "type" | "end">;
  let { value = $bindable(""), input = $bindable(), ...rest }: Props = $props();

  let visible = $state(false);
</script>

<Field {...rest} bind:value bind:input type={visible ? "text" : "password"}>
  {#snippet end()}
    <button type="button" aria-pressed={visible} onclick={() => (visible = !visible)}>
      {t(visible ? "common.hide" : "common.show")}
    </button>
  {/snippet}
</Field>

<style>
  button {
    height: 24px;
    margin-inline-end: 3px;
    padding-inline: 8px;
    border-radius: var(--round-small);
    color: var(--forest);
    font-weight: 500;
  }

  button:hover {
    background: var(--hover);
  }

  button:focus-visible {
    outline-offset: 0;
  }
</style>
