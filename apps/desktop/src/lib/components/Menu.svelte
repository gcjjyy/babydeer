<!--
@component
Draws the open menu; the window has one of these. See `popup.svelte.ts`.
-->
<script lang="ts">
  import Glyph from "./Glyph.svelte";
  import { closePopup, currentPopup, type MenuItem, type Popup } from "./popup.svelte";
  import { place } from "./place";

  const popup = $derived(currentPopup());
  const indented = $derived(
    popup?.entries.some((e) => typeof e === "object" && ("icon" in e || "checked" in e)),
  );

  /** Pixels between pressing and releasing a button that make it dragging. */
  const DRAG = 5;

  let element: HTMLElement | undefined = $state();
  let typed = "";
  let typedAt = 0;
  /** Where the button was pressed, if that was outside of the menu. */
  let pressedAt: { x: number; y: number } | null = null;

  function next(to: Popup) {
    return (menu: HTMLElement) => {
      const { x, y } = place(
        to.anchor,
        { width: menu.offsetWidth, height: menu.offsetHeight },
        { width: innerWidth, height: innerHeight },
        { prefer: "below", align: to.align, gap: to.anchor.height ? 4 : 0 },
      );
      menu.style.left = `${x}px`;
      menu.style.top = `${y}px`;
      const items = itemsOf(menu);
      const current = items.find(
        (item) => item.ariaChecked === "true" || item.ariaSelected === "true",
      );
      const first = to.keyboard || to.role === "listbox" ? (current ?? items[0]) : undefined;
      (first ?? menu).focus({ preventScroll: true });
      first?.scrollIntoView({ block: "nearest" });
    };
  }

  function itemsOf(menu: HTMLElement): HTMLElement[] {
    return [...menu.querySelectorAll<HTMLElement>("[data-item]:not([aria-disabled])")];
  }

  function choose(item: MenuItem) {
    if (item.disabled) return;
    closePopup();
    item.action();
  }

  function onkeydown(event: KeyboardEvent) {
    const items = itemsOf(element!);
    const at = items.indexOf(document.activeElement as HTMLElement);
    const go = (index: number) => items.at(index % items.length)?.focus();
    event.stopPropagation();
    switch (event.key) {
      case "ArrowDown":
        go(at + 1);
        break;
      case "ArrowUp":
        go(at < 0 ? -1 : at - 1);
        break;
      case "Home":
      case "PageUp":
        go(0);
        break;
      case "End":
      case "PageDown":
        go(-1);
        break;
      case "Escape":
      case "Tab":
        closePopup();
        break;
      case "Enter":
      case " ":
        items[at]?.click();
        break;
      default:
        if (event.key.length > 1 || event.ctrlKey || event.metaKey || event.altKey) return;
        jump(items, at, event.key);
    }
    event.preventDefault();
  }

  function jump(items: HTMLElement[], at: number, key: string) {
    const now = performance.now();
    typed = now - typedAt < 700 ? typed + key : key;
    typedAt = now;
    const start = typed.length === 1 ? at + 1 : Math.max(at, 0);
    const order = [...items.slice(start), ...items.slice(0, start)];
    const text = typed.toLowerCase();
    order.find((item) => item.textContent.trim().toLowerCase().startsWith(text))?.focus();
  }

  /** Press the button, drag to an item and release, as in native menus. */
  function onpointerup(event: PointerEvent, item: MenuItem) {
    if (event.button !== 0 || !pressedAt) return;
    if (Math.hypot(event.clientX - pressedAt.x, event.clientY - pressedAt.y) > DRAG) choose(item);
  }

  function onpointerdown(event: PointerEvent) {
    const target = event.target as Node;
    const inside = element?.contains(target);
    pressedAt = inside ? null : { x: event.clientX, y: event.clientY };
    if (!popup || inside) return;
    // The button that opened the menu closes it itself.
    if (!popup.opener?.contains(target) || popup.anchor.height === 0) closePopup({ focus: false });
  }
</script>

<svelte:window
  onresize={() => closePopup({ focus: false })}
  onblur={() => closePopup({ focus: false })}
/>
<svelte:document onpointerdowncapture={onpointerdown} />

{#if popup}
  {const { role, label, entries } = $derived(popup)}
  <div
    class={["menu", { indented }]}
    {role}
    aria-label={label}
    tabindex="-1"
    bind:this={element}
    {onkeydown}
    oncontextmenu={(event) => event.preventDefault()}
    {@attach next(popup)}
  >
    {#each entries as entry, i (i)}
      {#if entry === "line"}
        <hr />
      {:else if "heading" in entry}
        <p class="heading" role="presentation">{entry.heading}</p>
      {:else}
        {const { checked, radio, icon } = $derived(entry)}
        <!-- svelte-ignore a11y_click_events_have_key_events (the menu handles them) -->
        <div
          data-item
          class={["item", { danger: entry.danger }]}
          role={role === "listbox"
            ? "option"
            : checked === undefined
              ? "menuitem"
              : radio
                ? "menuitemradio"
                : "menuitemcheckbox"}
          aria-checked={role === "menu" ? checked : undefined}
          aria-selected={role === "listbox" ? (checked ?? false) : undefined}
          aria-disabled={entry.disabled || undefined}
          tabindex="-1"
          onclick={() => choose(entry)}
          onpointermove={(event) => {
            if (document.activeElement !== event.currentTarget) event.currentTarget.focus();
          }}
          onpointerleave={() => element?.focus({ preventScroll: true })}
          onpointerup={(event) => onpointerup(event, entry)}
        >
          {#if indented}
            <span class="mark">
              {#if checked}<Glyph name="check" />{:else if icon}<Glyph name={icon} />{/if}
            </span>
          {/if}
          <span class="label">
            <bdi>{entry.label}</bdi>
            {#if entry.note}<small><bdi>{entry.note}</bdi></small>{/if}
          </span>
          {#if entry.keys}<kbd>{entry.keys}</kbd>{/if}
        </div>
      {/if}
    {/each}
  </div>
{/if}

<style>
  .menu {
    position: fixed;
    z-index: 2;
    min-width: 176px;
    max-width: min(360px, calc(100vw - 16px));
    /* Leaves room for the button on the doorstep that opened it. */
    max-height: min(480px, calc(100vh - 80px));
    padding: 4px;
    border: 1px solid var(--edge-soft);
    border-radius: 14px;
    background: var(--paper);
    box-shadow: var(--shadow);
    overflow-y: auto;
    outline: none;
  }

  .item {
    display: flex;
    align-items: center;
    gap: 8px;
    min-height: 30px;
    padding: 4px 9px;
    border-radius: var(--round);
    outline: none;
  }

  .item:focus {
    background: var(--hover);
  }

  .item:focus-visible {
    background: var(--chosen);
  }

  .danger {
    color: var(--safflower);
  }

  .item[aria-disabled] {
    color: var(--ink-soft);
    opacity: 0.6;
  }

  .mark {
    flex: none;
    width: 16px;
    color: var(--ink-soft);
  }

  .danger .mark {
    color: inherit;
  }

  .label {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  small {
    display: block;
    overflow: hidden;
    font: var(--small);
    color: var(--ink-soft);
    text-overflow: ellipsis;
  }

  kbd {
    padding-inline-start: 16px;
    font: var(--small);
    color: var(--ink-soft);
  }

  .heading {
    padding: 6px 8px 2px;
    font: var(--small);
    color: var(--ink-soft);
  }

  hr {
    margin: 4px 8px;
    border: 0;
    border-top: 1px solid var(--seam);
  }
</style>
