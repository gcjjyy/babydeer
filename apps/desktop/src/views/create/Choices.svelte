<!--
@component
How archives are made: presets, format, compression, password, parts. Choices the
format does not have are not there, but what was chosen comes back with one that does.
-->
<script lang="ts">
  import Glyph from "$lib/components/Glyph.svelte";
  import Button from "$lib/components/Button.svelte";
  import Checkbox from "$lib/components/Checkbox.svelte";
  import Choice from "$lib/components/Choice.svelte";
  import FormRow from "$lib/components/FormRow.svelte";
  import PasswordField from "$lib/components/PasswordField.svelte";
  import { t, type Key } from "$lib/i18n/index.svelte";
  import FormatChoice from "./FormatChoice.svelte";
  import MoreOptions from "./MoreOptions.svelte";
  import { hintFor } from "$lib/password";
  import { EFFORTS, effortOf, levelOf, parsePatterns } from "./options";
  import SelfExtractorFields from "./SelfExtractorFields.svelte";
  import SplitChoice from "./SplitChoice.svelte";
  import type { CreateState } from "./state.svelte";

  interface Props {
    create: CreateState;
    onsavepreset: () => void;
  }
  let { create, onsavepreset }: Props = $props();

  const id = $props.id();
  let unfolded = $state(false);

  const write = $derived(create.format.write!);
  const options = $derived(create.fitted);
  const compresses = $derived(write.methods.some((method) => method.levels));
  const encrypting = $derived(
    create.converting
      ? create.newPassword === "keep" || (create.newPassword === "set" && create.password !== "")
      : create.password !== "",
  );

  const passwordHint = $derived(hintFor(create.password, write.asciiPasswords));

  /** What is set behind "More options", so that nothing happens unexpectedly. */
  const hidden = $derived.by(() => {
    const named = [
      write.methods.find((method) => method.id === options.method)?.name,
      write.ciphers.find((cipher) => cipher.id === options.cipher)?.name,
      ...Object.values(options.extra),
      !create.converting && write.comment && create.comment.trim() && t("create.comment"),
      !create.converting &&
        parsePatterns(create.exclude)
          .map((pattern) => `−${pattern}`)
          .join(" "),
      options.test && t("create.test"),
      options.trashSource && t("create.trash"),
    ];
    return named.filter(Boolean).join(", ");
  });

  function presetName(preset: (typeof create.presets)[number]): string {
    return preset.own
      ? preset.id
      : t(`create.preset_${preset.id}` as Key & `create.preset_${"usual" | "fast"}`);
  }

  function toggleSelfExtractor(on: boolean) {
    create.runner.settle();
    create.selfExtractor = on ? { title: "", message: "", folder: "", run: null } : null;
  }
</script>

<div class="choices">
  <FormRow label={t("create.presets")}>
    <div class="presets" role="group" aria-label={t("create.presets")}>
      {#each create.presets as preset (preset.id)}
        <button
          type="button"
          aria-pressed={create.preset === preset.id}
          onclick={() => create.applyPreset(preset.options)}
        >
          {presetName(preset)}
        </button>
      {/each}
      {#if create.preset === null}
        <Button look="quiet" onclick={onsavepreset}>
          <Glyph name="add" />{t("create.savePreset")}
        </Button>
      {/if}
    </div>
  </FormRow>

  <FormRow label={t("create.format")}>
    <FormatChoice
      value={create.format.id}
      onchange={(format) => create.chooseFormat(format)}
      single={create.each || create.items.length === 1}
    />
    {#if create.tooMany}<p class="error" role="alert">{t("create.singleFile")}</p>{/if}
  </FormRow>

  {#if compresses}
    <FormRow label={t("create.compression")}>
      <Choice
        label={t("create.compression")}
        options={EFFORTS.map((effort) => ({ value: effort, label: t(`create.effort_${effort}`) }))}
        value={effortOf(options.level)}
        onchange={(effort) => create.change({ level: levelOf(effort) })}
      />
    </FormRow>
  {/if}

  {#if create.canEncrypt}
    <FormRow label={t("create.password")}>
      <div class="stack">
        {#if create.converting}
          <Choice
            label={t("create.password")}
            options={(["keep", "none", "set"] as const).map((value) => ({
              value,
              label: t(`create.password_${value}`),
            }))}
            bind:value={create.newPassword}
          />
        {/if}
        {#if !create.converting || create.newPassword === "set"}
          <PasswordField
            label={t(create.converting ? "create.newPassword" : "create.password")}
            hideLabel
            placeholder={t(create.converting ? "create.passwordMissing" : "create.noPassword")}
            autocomplete="new-password"
            bind:value={create.password}
            hint={passwordHint && t(passwordHint)}
          />
        {/if}
        {#if write.encryptNames && encrypting}
          <Checkbox
            checked={options.encryptNames}
            onchange={(encryptNames) => create.change({ encryptNames })}
          >
            {t("create.hideNames")}
          </Checkbox>
        {/if}
      </div>
    </FormRow>
  {/if}

  {#if write.volumes && !create.program}
    <FormRow label={t("create.split")}>
      <SplitChoice
        value={create.options.volumeSize}
        onchange={(volumeSize) => create.change({ volumeSize })}
        bind:own={create.ownSize}
      />
    </FormRow>
  {/if}

  {#if !create.converting && (create.items.length > 1 || write.selfExtracting)}
    <FormRow>
      <div class="stack">
        {#if create.items.length > 1}
          <Checkbox bind:checked={create.each} onchange={() => create.runner.settle()}>
            {t("create.each")}
          </Checkbox>
        {/if}
        {#if write.selfExtracting && !create.each}
          <Checkbox
            checked={create.selfExtractor !== null}
            onchange={toggleSelfExtractor}
            hint={create.selfExtractor ? t("create.selfExtractingHint") : undefined}
          >
            {t("create.selfExtracting")}
          </Checkbox>
          {#if create.selfExtractor}
            <SelfExtractorFields
              value={create.selfExtractor}
              onchange={(value) => (create.selfExtractor = value)}
            />
          {/if}
        {/if}
      </div>
    </FormRow>
  {/if}

  <FormRow>
    <button
      type="button"
      class={["unfold", { unfolded }]}
      aria-expanded={unfolded}
      aria-controls={unfolded ? `${id}-more` : undefined}
      onclick={() => (unfolded = !unfolded)}
    >
      <Glyph name="chevronRight" />
      <span>{t("create.more")}</span>
      {#if !unfolded && hidden}<small>{hidden}</small>{/if}
    </button>
    {#if unfolded}
      <div id="{id}-more"><MoreOptions {create} /></div>
    {/if}
  </FormRow>
</div>

<style>
  .choices {
    display: grid;
    gap: 12px;
    padding: 12px var(--margin) 16px;
  }

  .presets {
    display: flex;
    flex-wrap: wrap;
    gap: 0 4px;
  }

  .presets button {
    max-width: 200px;
    height: var(--row);
    padding-inline: 10px;
    overflow: hidden;
    border-radius: var(--round);
    font-weight: 500;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .presets button:hover {
    background: var(--hover);
  }

  .presets button[aria-pressed="true"] {
    background: var(--chosen);
  }

  .stack {
    display: grid;
    justify-items: start;
    gap: 8px;
  }

  .stack > :global(.field),
  .stack > :global(.fields) {
    width: 100%;
  }

  .stack > :global(label:first-child) {
    margin-top: 6px;
  }

  .error {
    margin-top: 4px;
    font: var(--small);
    color: var(--safflower);
  }

  .unfold {
    display: flex;
    align-items: center;
    gap: 4px;
    max-width: 100%;
    height: var(--row);
    margin-inline-start: -4px;
    padding-inline: 4px 10px;
    border-radius: var(--round);
    font-weight: 500;
  }

  .unfold:hover {
    background: var(--hover);
  }

  .unfold > :global(svg) {
    transition: rotate var(--quick);
  }

  .unfolded > :global(svg) {
    rotate: 90deg;
  }

  .unfold span {
    flex: none;
  }

  .unfold small {
    min-width: 0;
    margin-inline-start: 6px;
    overflow: hidden;
    font: var(--small);
    color: var(--ink-soft);
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  [id$="-more"] {
    padding-top: 8px;
  }
</style>
