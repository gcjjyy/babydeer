<!--
@component
Whether an archive is cut into parts, and how large they are.
-->
<script lang="ts">
  import { tick } from "svelte";
  import Field from "$lib/components/Field.svelte";
  import Select from "$lib/components/Select.svelte";
  import { formatSize } from "$lib/i18n/format";
  import { t } from "$lib/i18n/index.svelte";
  import { parseSize, SPLITS } from "./options";

  interface Props {
    /** In bytes; null for a single file. */
    value: number | null;
    onchange: (size: number | null) => void;
    /** Another size as it is being typed; null if one of the usual ones is chosen. */
    own: string | null;
    /** The field for another size is below the menu, not next to it. */
    stacked?: boolean;
  }
  let { value, onchange, own = $bindable(), stacked = false }: Props = $props();

  const OTHER = "other";
  const NOTES: Partial<Record<keyof typeof SPLITS, string>> = $derived({
    mail: t("create.splitMail"),
    disc: t("create.splitDisc"),
    fat: t("create.splitFat"),
  });

  let input: HTMLInputElement | undefined = $state();
  let left = $state(false);

  const sizes = $derived(Object.values(SPLITS) as number[]);
  const options = $derived([
    { value: null, label: t("create.splitNo") },
    ...Object.entries(SPLITS).map(([id, size]) => {
      const note = NOTES[id as keyof typeof SPLITS];
      return { value: size, label: formatSize(size), ...(note && { note }) };
    }),
    // From a preset or the settings.
    ...(value !== null && !sizes.includes(value) ? [{ value, label: formatSize(value) }] : []),
    { value: OTHER, label: t("create.splitOther") },
  ]);

  async function choose(chosen: number | string | null) {
    left = false;
    if (chosen !== OTHER) {
      own = null;
      onchange(chosen as number | null);
      return;
    }
    own = "";
    await tick();
    input?.focus();
  }
</script>

<div class={["split", { stacked }]}>
  <Select
    label={t("create.split")}
    hideLabel
    {options}
    value={own === null ? value : OTHER}
    onchange={choose}
  />
  {#if own !== null}
    <Field
      label={t("create.splitSize")}
      hideLabel
      placeholder={t("create.splitSize")}
      bind:value={own}
      bind:input
      error={left && parseSize(own) === null ? t("create.splitInvalid") : null}
      onblur={() => (left = true)}
    />
  {/if}
</div>

<style>
  .split {
    display: grid;
    grid-template-columns: minmax(0, 200px) minmax(0, 1fr);
    gap: 8px;
  }

  .stacked {
    grid-template-columns: minmax(0, 1fr);
  }
</style>
