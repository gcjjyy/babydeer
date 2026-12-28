<!--
@component
The entries of the right-click menu: which there are, and in which order.
-->
<script lang="ts">
  import { tick } from "svelte";
  import Glyph from "$lib/components/Glyph.svelte";
  import type { MenuItem } from "$lib/api/types";
  import Button from "$lib/components/Button.svelte";
  import Checkbox from "$lib/components/Checkbox.svelte";
  import { t } from "$lib/i18n/index.svelte";

  interface Props {
    items: readonly MenuItem[];
    onchange: (items: MenuItem[]) => void;
  }
  let { items, onchange }: Props = $props();

  let list: HTMLElement;
  /** For screen readers, which do not see that something has moved. */
  let moved = $state("");

  function label({ id }: MenuItem): string {
    const name = t("menu.example");
    const extension = { "compress-zip": ".zip", "compress-7z": ".7z" }[id as string] ?? "";
    return t(`menu.${id}`, { name: name + extension });
  }

  async function move(from: number, by: 1 | -1) {
    const to = from + by;
    if (to < 0 || to >= items.length) return;
    const next = [...items];
    const [item] = next.splice(from, 1);
    next.splice(to, 0, item!);
    onchange(next);
    moved = t("settings.menuMoved", {
      name: label(item!),
      position: to + 1,
      count: items.length,
    });
    // The keyboard goes with the entry; at the end of the list only the way back is left.
    await tick();
    const buttons = [...list.children[to]!.querySelectorAll<HTMLButtonElement>(".button")];
    const wanted = buttons[by < 0 ? 0 : 1]!;
    (wanted.disabled ? buttons.find((button) => !button.disabled) : wanted)?.focus();
  }
</script>

<ul bind:this={list}>
  {#each items as item, i (item.id)}
    <li>
      <Checkbox
        checked={item.enabled}
        onchange={(enabled) =>
          onchange(items.map((other) => (other === item ? { ...item, enabled } : other)))}
      >
        {label(item)}
      </Checkbox>
      <span class="move">
        <Button
          look="quiet"
          label={t("settings.menuUp", { name: label(item) })}
          disabled={i === 0}
          onclick={() => move(i, -1)}
        >
          <Glyph name="chevronUp" />
        </Button>
        <Button
          look="quiet"
          label={t("settings.menuDown", { name: label(item) })}
          disabled={i === items.length - 1}
          onclick={() => move(i, 1)}
        >
          <Glyph name="chevronDown" />
        </Button>
      </span>
    </li>
  {/each}
</ul>
<p class="visually-hidden" aria-live="polite">{moved}</p>

<style>
  li {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    min-height: var(--row);
  }

  .move {
    display: flex;
    flex: none;
  }

  .move :global(.button) {
    height: 28px;
    color: var(--ink-soft);
  }
</style>
