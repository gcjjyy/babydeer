<!--
@component
The formats most people need as tiles, and a menu with the others.
-->
<script lang="ts">
  import Glyph from "$lib/components/Glyph.svelte";
  import { getApp } from "$lib/app.svelte";
  import Choice from "$lib/components/Choice.svelte";
  import { menuButton, type MenuEntry } from "$lib/components/popup.svelte";
  import { t } from "$lib/i18n/index.svelte";

  interface Props {
    /** Id of the format. */
    value: string;
    onchange: (format: string) => void;
    /** A single file, for which there are formats of their own. */
    single: boolean;
  }
  let { value, onchange, single }: Props = $props();

  const COMMON = ["zip", "7z", "egg", "alz", "tar.gz"] as const;

  const formats = getApp().startup.formats.filter((format) => format.write);
  const common = COMMON.flatMap((id) => formats.filter((format) => format.id === id));
  const others = formats.filter((format) => !common.includes(format));

  const other = $derived(others.find((format) => format.id === value));

  function entries(): MenuEntry[] {
    return others.map(({ id, name, write }) => ({
      label: name,
      radio: true,
      checked: id === value,
      ...(!single && !write!.multipleFiles && { disabled: true, note: t("create.singleFile") }),
      action: () => onchange(id),
    }));
  }
</script>

<div class="formats">
  <Choice
    label={t("create.format")}
    layout="tiles"
    options={common.map(({ id, name }) => ({
      value: id,
      label: name,
      note: t(`create.format_${id as (typeof COMMON)[number]}`),
    }))}
    {value}
    {onchange}
  >
    {#if others.length > 0}
      <button
        type="button"
        class={{ chosen: other }}
        {@attach menuButton(entries, { label: t("create.otherFormats"), align: "end" })}
      >
        <span>{other?.name ?? t("create.otherFormats")}</span>
        <Glyph name="chevronDown" />
      </button>
    {/if}
  </Choice>
</div>

<style>
  @media (min-width: 1440px) {
    .formats {
      --columns: 6;
    }
  }

  button {
    display: flex;
    align-items: center;
    justify-content: space-between;
    min-width: 0;
    min-height: 52px;
    padding-inline: 12px 8px;
    border: 1px solid var(--edge-soft);
    border-radius: var(--round);
    background: var(--paper);
    font-weight: 500;
    transition: background-color var(--quick);
  }

  button:hover {
    background: linear-gradient(var(--hover), var(--hover)) var(--paper);
  }

  .chosen,
  .chosen:hover {
    border-color: var(--indigo);
    background: var(--chosen);
    box-shadow: inset 0 0 0 1px var(--indigo);
  }
</style>
