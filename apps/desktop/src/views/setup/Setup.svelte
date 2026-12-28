<!--
@component
Six questions that make a Baby Deer that fits. The fawn keeps company at
the left; nothing is changed before the last step, and all of it can be skipped.
-->
<script lang="ts">
  import { tick } from "svelte";
  import { fly } from "svelte/transition";
  import { prefersReducedMotion } from "svelte/motion";
  import { getApp } from "$lib/app.svelte";
  import Button from "$lib/components/Button.svelte";
  import Doorstep, { type MainAction } from "$lib/components/Doorstep.svelte";
  import Frame from "$lib/components/Frame.svelte";
  import Fawn, { type Mood } from "$lib/components/Fawn.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import QuestionStep from "./QuestionStep.svelte";
  import ResultStep from "./ResultStep.svelte";
  import { QUESTIONS, SetupState, type Question } from "./state.svelte";
  import SummaryStep from "./SummaryStep.svelte";

  const app = getApp();
  const setup = new SetupState(app);

  let side: HTMLElement | undefined = $state();

  const question = $derived(QUESTIONS.find((id) => id === setup.step));

  const mood = $derived.by((): Mood => {
    if (setup.problem) return "sad";
    return setup.finished ? "happy" : "calm";
  });

  const main = $derived.by((): MainAction => {
    const run = () => setup.next();
    if (question) return { label: t("setup.next"), run };
    if (setup.step === "summary") return { label: t("setup.apply"), run };
    if (setup.problem) return { label: t("jobs.tryAgain"), run: () => setup.apply() };
    return { label: t("setup.start"), run, disabled: setup.working };
  });

  // Arrow keys choose an answer, Enter goes on: the keyboard has to be at the answers.
  $effect(() => {
    void setup.step;
    void setup.working;
    void tick().then(() => {
      side?.scrollTo(0, 0);
      const answer = side?.querySelector<HTMLElement>("input:checked");
      const main = document.querySelector<HTMLElement>("footer .button.main");
      (answer ?? main)?.focus({ preventScroll: true });
      // A language chosen earlier can be far down the list.
      answer?.closest("label")?.scrollIntoView({ block: "nearest" });
    });
  });

  function showAssistants() {
    setup.leave();
    app.show({ name: "settings", page: "terminal" });
  }

  const turn = $derived({
    x: setup.forward ? 32 : -32,
    duration: prefersReducedMotion.current ? 0 : 200,
  });
</script>

<Frame onsubmit={main.run}>
  <div class="setup">
    <div class="picture"><Fawn {mood} /></div>
    <div class="side" bind:this={side}>
      {#key setup.step}
        <div class="page" in:fly={turn}>
          {#if question}
            <QuestionStep {setup} question={question as Question} />
          {:else if setup.step === "summary"}
            <SummaryStep {setup} />
          {:else}
            <ResultStep {setup} />
          {/if}
        </div>
      {/key}
    </div>
  </div>
  {#snippet doorstep()}
    <Doorstep {main} submit>
      {#if setup.step !== "result" || setup.problem}
        <Button look="quiet" onclick={() => setup.skip()}>{t("setup.skip")}</Button>
      {:else if setup.answers.terminal === "yes" && !setup.working}
        <Button look="quiet" onclick={showAssistants}>{t("setup.assistant")}</Button>
      {/if}
      {#snippet actions()}
        {#if setup.canGoBack}
          <Button onclick={() => setup.back()}>{t("common.back")}</Button>
        {/if}
      {/snippet}
    </Doorstep>
  {/snippet}
</Frame>

<style>
  .setup {
    display: grid;
    flex: 1;
    grid-template-columns: 42% minmax(0, 1fr);
    min-height: 0;
  }

  .picture {
    display: flex;
    align-items: end;
    justify-content: center;
    margin-block: var(--margin);
    margin-inline-start: var(--margin);
    padding-inline: 5%;
    border-radius: 26px;
    background: var(--meadow);
    overflow: hidden;
  }

  /* The question is always at the same height, however many answers there are. */
  .side {
    padding: clamp(20px, 13vh, 140px) clamp(24px, 5vw, 64px) 24px;
    overflow: hidden auto;
  }

  .page {
    width: 100%;
    max-width: 480px;
  }

  .picture :global(svg) {
    max-width: 420px;
  }

  @media (max-width: 759px) {
    .setup {
      grid-template-columns: 32% minmax(0, 1fr);
    }
  }
</style>
