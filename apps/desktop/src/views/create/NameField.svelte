<!--
@component
Name of the new archive, on the doorstep. The extension follows the format, so it
cannot be edited.
-->
<script lang="ts">
  import { getApp } from "$lib/app.svelte";
  import { hideTip, showTip } from "$lib/components/tips.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import { forbiddenIn } from "./options";
  import type { CreateState } from "./state.svelte";

  interface Props {
    create: CreateState;
    input?: HTMLInputElement | undefined;
  }
  let { create, input = $bindable() }: Props = $props();

  const { platform } = getApp().startup;
  const id = $props.id();
  const problem = $derived(create.nameProblem);

  function oninput(event: Event & { currentTarget: HTMLInputElement }) {
    create.runner.settle();
    create.ownName = event.currentTarget.value;
    if (problem === null) hideTip();
    else showTip(explain(problem), event.currentTarget);
  }

  function explain(problem: NonNullable<typeof create.nameProblem>): string {
    if (problem !== "characters") return t(`create.name_${problem}`);
    return t("create.name_characters", { characters: forbiddenIn(platform) });
  }
</script>

<div class={["name", { wrong: problem }]}>
  <label for={id}>{t("create.name")}</label>
  <div class="box">
    <input
      {id}
      type="text"
      dir="auto"
      autocomplete="off"
      spellcheck="false"
      aria-invalid={problem ? true : undefined}
      value={create.name}
      {oninput}
      onblur={hideTip}
      bind:this={input}
    />
    <span>.{create.extension}</span>
  </div>
</div>

<style>
  .name {
    flex: 0 1 260px;
    min-width: 0;
    height: 44px;
    padding: 4px 12px;
    border: 1px solid var(--edge);
    border-radius: 14px;
    background: var(--paper);
  }

  label {
    display: block;
    font: 11px/14px var(--font);
    color: var(--ink-soft);
  }

  .box {
    display: flex;
    align-items: center;
    height: 20px;
    font-weight: 600;
  }

  .name:focus-within {
    border-color: var(--forest);
    box-shadow: inset 0 0 0 1px var(--forest);
  }

  .wrong,
  .wrong:focus-within {
    border-color: var(--safflower);
    box-shadow: inset 0 0 0 1px var(--safflower);
  }

  input {
    flex: 1;
    min-width: 0;
    height: 100%;
    padding: 0;
    border: 0;
    background: none;
    outline: none;
  }

  span {
    flex: none;
    color: var(--ink-soft);
  }
</style>
