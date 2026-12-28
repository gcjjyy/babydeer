<!--
@component
Rises from the doorstep and takes its place: a question, or something about the
current view. It is not modal, the rest of the window stays usable. Enter
presses the main button, Escape calls `onclose`. An element with
`data-autofocus` gets the focus, otherwise the main button.
-->
<script lang="ts" module>
  import { SvelteMap } from "svelte/reactivity";

  /** Had the focus before the first of several panels that follow each other. */
  let opener: HTMLElement | null = null;
  /** Of all that are there; one can be in front of another. */
  const heights = new SvelteMap<string, number>();

  /**
   * How high the panel would like to be, or 0 if there is none. For windows that can
   * grow; in the others, a panel that is too high is scrolled.
   */
  export function panelHeight(): number {
    return Math.max(0, ...heights.values());
  }
</script>

<script lang="ts">
  import { onMount, tick, type Snippet } from "svelte";
  import { cubicOut } from "svelte/easing";
  import { prefersReducedMotion } from "svelte/motion";
  import Glyph from "./Glyph.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import Button from "./Button.svelte";
  import Doorstep, { type MainAction } from "./Doorstep.svelte";

  interface Props {
    title: string;
    main?: MainAction | undefined;
    onclose: () => void;
    /** What closing the panel means, "Close" if nothing is said. */
    closeLabel?: string;
    /** As a cross in the corner, if there are enough buttons on the doorstep. */
    closeAs?: "button" | "cross";
    /** More buttons, before the one that closes. */
    actions?: Snippet | undefined;
    /** On the doorstep, at the other side of the buttons. */
    note?: Snippet | undefined;
    children: Snippet;
  }
  let {
    title,
    main,
    onclose,
    closeLabel = t("common.close"),
    closeAs = "button",
    actions: more,
    note,
    children,
  }: Props = $props();

  const id = $props.id();
  let form: HTMLFormElement;

  onMount(() => {
    const before = document.activeElement;
    if (before instanceof HTMLElement && before !== document.body) opener = before;
    // Nobody wants to be interrupted while typing.
    if (!(before instanceof HTMLInputElement)) {
      const wanted =
        form.querySelector<HTMLElement>("[data-autofocus]") ??
        [...form.querySelectorAll<HTMLElement>(".button")].at(-1);
      wanted?.focus({ preventScroll: true });
    }
    return async () => {
      await tick();
      const lost = document.activeElement === null || document.activeElement === document.body;
      if (lost) opener?.focus({ preventScroll: true });
    };
  });

  function measure(content: HTMLElement) {
    const body = content.parentElement!;
    const { paddingTop, paddingBottom } = getComputedStyle(body);
    const padding = parseFloat(paddingTop) + parseFloat(paddingBottom);
    const observer = new ResizeObserver(() => {
      heights.set(id, form.offsetHeight - body.clientHeight + padding + content.offsetHeight);
    });
    observer.observe(content);
    return () => {
      observer.disconnect();
      heights.delete(id);
    };
  }

  function rise(_node: Element) {
    return {
      duration: prefersReducedMotion.current ? 0 : 180,
      easing: cubicOut,
      css: (_t: number, u: number) => `transform: translateY(${u * 100}%)`,
    };
  }
</script>

<div
  role="dialog"
  tabindex="-1"
  aria-labelledby="{id}-title"
  onkeydown={(event) => {
    if (event.key !== "Escape") return;
    event.stopPropagation();
    onclose();
  }}
>
  <form
    bind:this={form}
    onsubmit={(event) => {
      event.preventDefault();
      if (main && !main.disabled) main.run();
    }}
  >
    <div class="opening">
      <div class="body" in:rise|global>
        <div {@attach measure}>
          <div class="top">
            <h2 id="{id}-title" class="selectable">{title}</h2>
            {#if closeAs === "cross"}
              <Button look="quiet" label={closeLabel} onclick={onclose}>
                <Glyph name="close" />
              </Button>
            {/if}
          </div>
          {@render children()}
        </div>
      </div>
    </div>
    <Doorstep {main} submit children={note} {actions} />
  </form>
</div>

{#snippet actions()}
  {@render more?.()}
  {#if closeAs === "button"}<Button onclick={onclose}>{closeLabel}</Button>{/if}
{/snippet}

<style>
  [role="dialog"] {
    position: absolute;
    z-index: 1;
    inset-inline: 0;
    bottom: 0;
    max-height: calc(100% - 56px);
  }

  [role="dialog"],
  form,
  .opening {
    display: flex;
    flex-direction: column;
    min-height: 0;
  }

  /* The body rises from behind the doorstep. */
  .opening {
    overflow: hidden;
  }

  .body {
    min-height: 0;
    padding: 20px 20px;
    border-radius: var(--round-large) var(--round-large) 0 0;
    background: var(--mist);
    overflow-y: auto;
  }

  .top {
    display: flex;
    align-items: start;
    justify-content: space-between;
    gap: 16px;
    margin-bottom: 8px;
  }

  .top :global(.button) {
    margin-block: -4px;
    margin-inline-end: -8px;
  }

  h2 {
    font: var(--title);
    overflow-wrap: anywhere;
  }
</style>
