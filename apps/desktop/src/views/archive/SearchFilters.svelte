<script lang="ts">
  import { untrack } from "svelte";
  import Button from "$lib/components/Button.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import type { ArchiveState } from "./state.svelte";

  let { archive }: { archive: ArchiveState } = $props();
  let fields = $state(untrack(() => ({ ...archive.filters })));
  const units = ["bytes", "kilobytes", "megabytes", "gigabytes", "terabytes"] as const;
  const limit = $derived(Math.floor(Number.MAX_SAFE_INTEGER / fields.unit));
</script>

<form
  aria-label={t("archive.filters")}
  onsubmit={(event) => {
    event.preventDefault();
    void archive.applyFilters({ ...fields });
  }}
>
  <label class="content">
    {t("archive.contains")}
    <input type="text" maxlength="2048" bind:value={fields.content} />
  </label>
  <label>
    {t("archive.modifiedFrom")}
    <input type="date" max={fields.through || "9999-12-31"} bind:value={fields.from} />
  </label>
  <label>
    {t("archive.modifiedTo")}
    <input type="date" min={fields.from} max="9999-12-31" bind:value={fields.through} />
  </label>
  <label>
    {t("archive.minSize")}
    <input
      type="number"
      min="0"
      max={fields.maximum ?? limit}
      step="any"
      bind:value={fields.minimum}
    />
  </label>
  <label>
    {t("archive.maxSize")}
    <input
      type="number"
      min={fields.minimum ?? 0}
      max={limit}
      step="any"
      bind:value={fields.maximum}
    />
  </label>
  <select aria-label={t("archive.sizeUnit")} bind:value={fields.unit}>
    {#each units as unit, i (unit)}
      <option value={1024 ** i}>{t(`units.${unit}`, { value: "" }).trim()}</option>
    {/each}
  </select>
  <Button type="submit">{t("archive.search")}</Button>
</form>

<style>
  form {
    display: grid;
    flex: none;
    grid-template-columns:
      minmax(0, 2fr) repeat(2, minmax(140px, 1.5fr)) repeat(2, minmax(0, 1fr))
      auto auto;
    align-items: end;
    gap: 8px;
    padding: 8px var(--margin);
    border-bottom: 1px solid var(--seam);
  }

  label {
    display: grid;
    gap: 4px;
    min-width: 0;
  }

  input,
  select {
    min-width: 0;
    height: var(--row);
    padding-inline: 6px;
    border: 1px solid var(--edge-soft);
    border-radius: var(--round);
    background: var(--paper);
    color: var(--ink);
  }

  @media (max-width: 940px) {
    form {
      grid-template-columns: repeat(2, minmax(0, 1fr)) auto auto;
    }
    .content {
      grid-column: 3 / 5;
      grid-row: 1;
    }
  }
</style>
