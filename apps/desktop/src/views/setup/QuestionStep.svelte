<!--
@component
One question with its answers. A click on an answer goes on to the next question.
-->
<script lang="ts">
  import Choice from "$lib/components/Choice.svelte";
  import FileTypes from "$lib/components/FileTypes.svelte";
  import MenuPicture from "$lib/components/MenuPicture.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import { answersTo } from "./answers";
  import type { Question, SetupState } from "./state.svelte";

  interface Props {
    setup: SetupState;
    question: Question;
  }
  let { setup, question }: Props = $props();

  const options = $derived(answersTo(question, setup));
  const items = $derived(setup.system?.recommended.menu.items ?? []);

  function pick(value: string) {
    setup.answer(question, value);
    // This one needs a second look.
    if (value !== "choose") setup.next();
  }
</script>

<p class="step">{t("setup.step", { step: setup.position + 1, steps: setup.questions.length })}</p>
<h1>{t(`setup.${question}`)}</h1>
<p class="why">{t(`setup.${question}Why`)}</p>
<Choice
  label={t(`setup.${question}`)}
  layout="rows"
  {options}
  value={setup.answers[question]}
  onchange={(value) => setup.answer(question, value)}
  onpick={pick}
/>
{#if question === "files" && setup.answers.files === "choose" && setup.system}
  <div class="more">
    <FileTypes
      associations={setup.system.associations}
      chosen={setup.chosen}
      onchange={(chosen) => (setup.chosen = chosen)}
    />
  </div>
{:else if question === "menu" && setup.answers.menu === "yes"}
  <div class="more pictures">
    <MenuPicture {items} of="archive" />
    <MenuPicture {items} of="files" />
  </div>
{/if}

<style>
  .step {
    color: var(--ink-soft);
  }

  h1 {
    margin-top: 4px;
    font: var(--question);
    letter-spacing: -0.01em;
    text-wrap: balance;
  }

  .why {
    margin: 4px 0 20px;
    color: var(--ink-soft);
  }

  .more {
    margin-top: 20px;
  }

  .pictures {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 20px;
  }
</style>
