<!--
@component
All answers once more, before anything is changed.
-->
<script lang="ts">
  import { t, type Key } from "$lib/i18n/index.svelte";
  import { chosenAnswer } from "./answers";
  import type { Question, SetupState } from "./state.svelte";

  interface Props {
    setup: SetupState;
  }
  let { setup }: Props = $props();

  const TOPICS: Record<Question, Key> = {
    language: "setup.topicLanguage",
    files: "setup.topicFiles",
    click: "setup.topicClick",
    menu: "setup.topicMenu",
    format: "setup.topicFormat",
    terminal: "setup.topicTerminal",
  };
</script>

<h1>{t("setup.check")}</h1>
<p class="why">{t("setup.checkWhy")}</p>
<dl>
  {#each setup.questions as question (question)}
    <div>
      <dt id="setup-{question}">{t(TOPICS[question])}</dt>
      <dd>{chosenAnswer(question, setup)}</dd>
      <dd class="change">
        <button
          type="button"
          aria-describedby="setup-{question}"
          onclick={() => setup.revise(question)}
        >
          {t("setup.change")}
        </button>
      </dd>
    </div>
  {/each}
</dl>

<style>
  h1 {
    font: var(--question);
    letter-spacing: -0.01em;
  }

  .why {
    margin: 4px 0 16px;
    color: var(--ink-soft);
  }

  dl > div {
    display: grid;
    grid-template-columns: minmax(0, 2fr) minmax(0, 3fr) auto;
    align-items: baseline;
    gap: 0 16px;
    padding-block: 6px;
    border-bottom: 1px solid var(--seam);
  }

  dt {
    color: var(--ink-soft);
  }

  dd {
    font-weight: 600;
  }

  button {
    height: 28px;
    margin-inline-end: -8px;
    padding-inline: 8px;
    border-radius: var(--round);
    color: var(--forest);
    font-weight: 500;
  }

  button:hover {
    background: var(--hover);
  }
</style>
