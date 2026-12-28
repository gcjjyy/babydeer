<!--
@component
Whatever a running job wants to know before it goes on.
-->
<script lang="ts">
  import type { JobState } from "$lib/jobs/job.svelte";
  import { fileName } from "$lib/paths";
  import ConflictPanel from "./ConflictPanel.svelte";
  import ReviewPanel from "./ReviewPanel.svelte";
  import PasswordPanel from "./PasswordPanel.svelte";

  interface Props {
    job: JobState;
  }
  let { job }: Props = $props();

  const question = $derived(job.question);
  const several = $derived("archives" in job.request && job.request.archives.length > 1);
</script>

{#if question?.kind === "conflict"}
  <!-- One panel per file, so that the choice for the last one is not repeated by accident. -->
  {#key question}<ConflictPanel {job} {question} />{/key}
{:else if question?.kind === "review"}
  {#key question}<ReviewPanel {job} {question} />{/key}
{:else if question?.kind === "password"}
  <!-- Another archive starts with an empty field. -->
  {#key question.archive}
    <PasswordPanel
      name={fileName(question.archive)}
      refusals={job.refusals}
      onunlock={(password, save) => job.answer({ kind: "password", password, save })}
      onskip={several ? () => job.answer({ kind: "skip" }) : undefined}
      onclose={() => job.answer({ kind: "cancel" })}
    />
  {/key}
{/if}
