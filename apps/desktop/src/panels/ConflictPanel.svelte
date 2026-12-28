<!--
@component
A running job wants to write a file that already exists, usually one of many. A
new archive can also take the place of an older one.
-->
<script lang="ts">
  import type { Question } from "$lib/api/types";
  import Button from "$lib/components/Button.svelte";
  import Checkbox from "$lib/components/Checkbox.svelte";
  import Panel from "$lib/components/Panel.svelte";
  import { formatDate, formatSize } from "$lib/i18n/format";
  import { t } from "$lib/i18n/index.svelte";
  import type { JobState } from "$lib/jobs/job.svelte";
  import { fileName } from "$lib/paths";

  interface Props {
    job: JobState;
    question: Question & { kind: "conflict" };
  }
  let { job, question }: Props = $props();

  let all = $state(false);

  /** The archive itself exists, about which nothing else is known yet. */
  const isOutput = $derived(["create", "convert"].includes(job.request.kind));
  const only = $derived(
    (job.request.kind === "create" && !job.request.each) ||
      (job.request.kind === "convert" && job.request.archives.length === 1),
  );

  const name = $derived(fileName(question.existing.path));
  const difference = $derived(
    Date.parse(question.incoming.modified ?? "") - Date.parse(question.existing.modified ?? ""),
  );
  const sides = $derived([
    { title: t("jobs.conflictExisting"), ...question.existing, newer: difference < 0 },
    { title: t("jobs.conflictIncoming"), ...question.incoming, newer: difference > 0 },
  ]);

  function answer(action: "rename" | "overwrite" | "skip") {
    void job.answer({ kind: "conflict", action, all });
  }
</script>

<Panel
  title={t(isOutput ? "jobs.outputExists" : "jobs.conflictTitle", { name })}
  main={{ label: t("jobs.keepBoth"), run: () => answer("rename") }}
  closeLabel={t("jobs.stop")}
  closeAs="cross"
  onclose={() => job.answer({ kind: "cancel" })}
>
  {#if isOutput}
    {const { size, modified } = $derived(question.existing)}
    <p>
      {t("jobs.outputExistsHint", { size: formatSize(size), date: formatDate(modified) })}
    </p>
  {:else}
    {@render comparison()}
  {/if}
  {#snippet note()}
    {#if !only}<Checkbox bind:checked={all}>{t("jobs.forAll")}</Checkbox>{/if}
  {/snippet}
  {#snippet actions()}
    {#if !only}<Button onclick={() => answer("skip")}>{t("jobs.skip")}</Button>{/if}
    <Button onclick={() => answer("overwrite")}>{t("jobs.replace")}</Button>
  {/snippet}
</Panel>

{#snippet comparison()}
  <div class="sides">
    {#each sides as { title, size, modified, newer } (title)}
      <section>
        <h3>{title}</h3>
        <p>{formatSize(size)}</p>
        <p>
          {modified ? formatDate(modified) : t("jobs.unknownDate")}
          {#if newer}<strong>{t("jobs.newer")}</strong>{:else if difference === 0}
            <strong>{t("jobs.sameTime")}</strong>
          {/if}
        </p>
      </section>
    {/each}
  </div>
{/snippet}

<style>
  .sides {
    display: flex;
    gap: 48px;
  }

  h3 {
    font: inherit;
    font-weight: 500;
  }

  p {
    font-variant-numeric: tabular-nums;
    color: var(--ink-soft);
  }

  strong {
    margin-inline-start: 8px;
    font-weight: 600;
    color: var(--ink);
  }
</style>
