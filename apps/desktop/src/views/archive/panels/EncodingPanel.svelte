<!--
@component
The first names of the archive in every plausible encoding. Whoever can read one
of the lines has found the right one.
-->
<script lang="ts">
  import Glyph from "$lib/components/Glyph.svelte";
  import { getApp } from "$lib/app.svelte";
  import Button from "$lib/components/Button.svelte";
  import { menuButton } from "$lib/components/popup.svelte";
  import Panel from "$lib/components/Panel.svelte";
  import { encodingName } from "$lib/encodings";
  import { t } from "$lib/i18n/index.svelte";
  import type { ArchiveState } from "../state.svelte";

  interface Props {
    archive: ArchiveState;
    onclose: () => void;
  }
  let { archive, onclose }: Props = $props();

  const app = getApp();
  const current = $derived(archive.archive!.encoding ?? "utf-8");
  const candidates = $derived(app.backend.previewEncodings(archive.path));

  const all = () =>
    app.startup.encodings.map((encoding) => ({
      label: encodingName(encoding),
      radio: true,
      checked: encoding === current,
      action: () => void archive.useEncoding(encoding),
    }));
</script>

<Panel title={t("archive.encodingQuestion")} {onclose}>
  {#await candidates then previews}
    <ul>
      {#each previews as { encoding, names } (encoding)}
        <li>
          <button
            type="button"
            aria-current={encoding === current ? "true" : undefined}
            onclick={() => archive.useEncoding(encoding)}
            {@attach (button) => {
              if (encoding === current) button.focus();
            }}
          >
            <span class="mark">
              {#if encoding === current}<Glyph name="check" />{/if}
            </span>
            <span class="names" translate="no">{names.join("   ")}</span>
            <span class="encoding">{encodingName(encoding)}</span>
          </button>
        </li>
      {/each}
    </ul>
  {/await}
  {#snippet note()}
    <Button {@attach menuButton(all)}>
      {t("archive.otherEncoding")}<Glyph name="chevronDown" size={14} />
    </Button>
  {/snippet}
</Panel>

<style>
  ul {
    margin-inline: calc(-1 * var(--margin));
  }

  button {
    display: grid;
    grid-template-columns: 16px minmax(0, 1fr) auto;
    align-items: center;
    gap: 8px;
    width: 100%;
    height: var(--row);
    padding-inline: var(--margin);
  }

  button:hover {
    background: var(--hover);
  }

  button[aria-current] {
    background: var(--chosen);
  }

  button:focus-visible {
    outline-offset: -2px;
  }

  .names {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: pre;
  }

  .encoding {
    color: var(--ink-soft);
  }
</style>
