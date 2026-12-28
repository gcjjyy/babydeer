<!--
@component
Review the selected entries once per archive. Escape and Enter on the initial
focus both cancel. Continuing with all files requires an explicit choice.
-->
<script lang="ts">
  import type { Answer, Question } from "$lib/api/types";
  import Button from "$lib/components/Button.svelte";
  import Choice from "$lib/components/Choice.svelte";
  import LongName from "$lib/components/LongName.svelte";
  import Panel from "$lib/components/Panel.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import type { JobState } from "$lib/jobs/job.svelte";

  type Action = Extract<Answer, { kind: "review" }>["action"];
  interface Props {
    job: JobState;
    question: Question & { kind: "review" };
  }
  let { job, question }: Props = $props();

  const choices = $derived.by(() => {
    const options: { value: Action; label: string }[] = [];
    if (question.other) options.push({ value: "omit", label: t("jobs.reviewOmit") });
    if (question.restrict) options.push({ value: "restrict", label: t("jobs.reviewRestrict") });
    options.push({ value: "extract", label: t("jobs.reviewExtract") });
    return options;
  });
  // svelte-ignore state_referenced_locally (the parent keys the panel by question)
  let action = $state<Action>(choices[0]!.value);
  const remaining = $derived(question.count - question.entries.length);
  const cancel = () => void job.answer({ kind: "cancel" });
</script>

<Panel
  title={t("jobs.reviewTitle", { name: question.archive })}
  main={{ label: t("common.cancel"), run: cancel }}
  closeAs="cross"
  onclose={cancel}
>
  <p>{t("jobs.reviewHint")}</p>
  <ul class="selectable">
    {#each question.entries as name}
      <li><LongName {name} /></li>
    {/each}
    {#if remaining > 0}
      <li>{t("jobs.moreProblems", { count: remaining })}</li>
    {/if}
  </ul>
  {#if choices.length > 1}
    <div style:--columns={choices.length}>
      <Choice label={t("jobs.operation")} layout="tiles" options={choices} bind:value={action} />
    </div>
  {/if}
  {#if action === "restrict"}
    <p class="limit">{t("jobs.reviewLimit")}</p>
  {/if}
  {#snippet actions()}
    <Button onclick={() => job.answer({ kind: "review", action })}>
      {choices.length > 1 ? t("jobs.goOn") : t("jobs.reviewExtract")}
    </Button>
  {/snippet}
</Panel>

<style>
  p {
    color: var(--ink-soft);
  }
  ul {
    list-style: none;
    padding: 0;
    margin: 12px 0;
    font-weight: 500;
  }
  li {
    min-width: 0;
  }
  div {
    max-width: 640px;
  }
  .limit {
    margin-top: 8px;
    font: var(--small);
  }
</style>
