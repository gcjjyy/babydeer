<!--
@component
What most people never need: how exactly it is compressed, and what happens before
and after.
-->
<script lang="ts">
  import { getApp } from "$lib/app.svelte";
  import Checkbox from "$lib/components/Checkbox.svelte";
  import Field from "$lib/components/Field.svelte";
  import Select from "$lib/components/Select.svelte";
  import { encodingName } from "$lib/encodings";
  import { formatSize } from "$lib/i18n/format";
  import { t } from "$lib/i18n/index.svelte";
  import { parseSize } from "./options";
  import type { CreateState } from "./state.svelte";

  interface Props {
    create: CreateState;
  }
  let { create }: Props = $props();

  const app = getApp();
  const id = $props.id();

  const { startup } = app;
  const options = $derived(create.fitted);
  const write = $derived(create.format.write!);
  const automatic = $derived({ value: null, label: t("formats.automatic") });

  const methods = $derived(write.methods.filter((method) => method.levels));
  const compressing = $derived(options.level > 0);

  const DICTIONARIES = ["1m", "4m", "16m", "32m", "64m", "128m", "256m"];

  /** `.z01, .z02 … .zip`, and for ZIPX `.zx01, .zx02 … .zipx`. */
  const partNames = $derived.by(() => {
    const zip = create.format.extensions[0] ?? "zip";
    const part = zip.replace("ip", "");
    return [
      { value: null, label: `.${part}01, .${part}02 … .${zip}` },
      { value: "pieces", label: `.${zip}.001, .${zip}.002 …` },
    ];
  });

  function setExtra(key: string, value: string | null) {
    create.change({ extra: { ...create.options.extra, [key]: value ?? "" } });
  }
</script>

<div class="more">
  {#if compressing && methods.length > 1}
    <Select
      label={t("create.method")}
      options={[automatic, ...methods.map((m) => ({ value: m.id, label: m.name }))]}
      value={options.method}
      onchange={(method) => create.change({ method })}
    />
  {/if}
  {#if write.ciphers.length > 1}
    <Select
      label={t("create.cipher")}
      options={[
        automatic,
        ...write.ciphers.map((cipher) => ({
          value: cipher.id,
          label: cipher.name,
          note: t(cipher.weak ? "create.cipherOld" : "create.cipherStrong"),
        })),
      ]}
      value={options.cipher}
      onchange={(cipher) => create.change({ cipher })}
    />
  {/if}
  {#if write.solid && compressing}
    <div class="wide">
      <Select
        label={t("create.solid")}
        options={[
          automatic,
          { value: "yes", label: t("common.yes") },
          { value: "no", label: t("common.no") },
        ]}
        value={options.solid === null ? null : options.solid ? "yes" : "no"}
        onchange={(choice) => create.change({ solid: choice === null ? null : choice === "yes" })}
      />
      <p>{t("create.solidHint")}</p>
    </div>
  {/if}

  {#each write.extra as { key, description } (key)}
    {const value = $derived(options.extra[key] ?? null)}
    {#if key === "dictionary"}
      <div class="wide">
        <Select
          label={t("formats.dictionary")}
          options={[
            automatic,
            ...DICTIONARIES.map((size) => ({ value: size, label: formatSize(parseSize(size)) })),
          ]}
          {value}
          onchange={(size) => setExtra(key, size)}
        />
        <p>{t("formats.dictionaryHint")}</p>
      </div>
    {:else if key === "code-page" || key === "names"}
      <div class="wide">
        <Select
          label={t(`formats.${key}`)}
          options={[
            automatic,
            ...startup.encodings.map((encoding) => ({
              value: encoding,
              label: encodingName(encoding),
            })),
          ]}
          {value}
          onchange={(encoding) => setExtra(key, encoding)}
        />
        <p>{t(`formats.${key}Hint`)}</p>
      </div>
    {:else if key === "posix"}
      {#if startup.platform !== "windows"}
        <div class="wide">
          <Checkbox
            look="switch"
            checked={value === "yes"}
            onchange={(on) => setExtra(key, on ? "yes" : null)}
            hint={t("formats.posixHint")}
          >
            {t("formats.posix")}
          </Checkbox>
        </div>
      {/if}
    {:else if key === "precise-times"}
      <div class="wide">
        <Checkbox
          look="switch"
          checked={value === "yes"}
          onchange={(on) => setExtra(key, on ? "yes" : null)}
          hint={t("formats.precise-timesHint")}
        >
          {t("formats.precise-times")}
        </Checkbox>
      </div>
    {:else if key === "label"}
      <div class="wide">
        <Field
          label={t("formats.label")}
          hint={t("formats.labelHint")}
          maxlength={32}
          value={value ?? ""}
          oninput={(event) => setExtra(key, event.currentTarget.value.trim())}
        />
      </div>
    {:else if key === "split"}
      {#if options.volumeSize !== null}
        <Select
          label={t("formats.split")}
          options={partNames}
          {value}
          onchange={(names) => setExtra(key, names)}
        />
      {/if}
    {:else if key !== "solid"}
      <!-- An option newer than this interface is better in English than not at all. -->
      <div class="wide" lang="en">
        <Field
          label={key}
          hint={description}
          value={value ?? ""}
          oninput={(event) => setExtra(key, event.currentTarget.value.trim())}
        />
      </div>
    {/if}
  {/each}

  {#if !create.converting}
    <div class="wide">
      <Field
        label={t("create.exclude")}
        hint={t("create.excludeHint")}
        bind:value={create.exclude}
      />
    </div>
    {#if write.comment}
      <div class="wide comment">
        <label for="{id}-comment">{t("create.comment")}</label>
        <textarea id="{id}-comment" rows="2" bind:value={create.comment}></textarea>
      </div>
    {/if}
  {/if}

  <div class="wide checks">
    <Checkbox look="switch" checked={options.test} onchange={(test) => create.change({ test })}>
      {t("create.test")}
    </Checkbox>
    <Checkbox
      look="switch"
      checked={options.trashSource}
      onchange={(trashSource) => create.change({ trashSource })}
    >
      {t("create.trash")}
    </Checkbox>
  </div>
</div>

<style>
  .more {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 12px;
  }

  .wide {
    grid-column: 1 / -1;
  }

  /* As wide as the ones that have half of the line. */
  .wide > :global(.select button) {
    width: calc(50% - 6px);
  }

  p {
    margin-top: 4px;
    font: var(--small);
    color: var(--ink-soft);
  }

  .comment {
    display: grid;
    gap: 4px;
  }

  .comment label {
    font-weight: 500;
  }

  textarea {
    display: block;
    width: 100%;
    padding: 6px 10px;
    border: 1px solid var(--edge);
    border-radius: var(--round);
    background: var(--paper);
    resize: vertical;
  }

  textarea:focus {
    border-color: var(--forest);
    box-shadow: 0 0 0 1px var(--forest);
    outline: none;
  }

  .checks {
    display: grid;
    justify-items: start;
    gap: 8px;
  }
</style>
