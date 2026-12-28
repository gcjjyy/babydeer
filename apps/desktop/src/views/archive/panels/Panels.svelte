<!--
@component
Whatever rises from the doorstep of an archive. Questions of a running job come
first, because it waits for the answer.
-->
<script lang="ts">
  import type { Row } from "$lib/api/types";
  import { getApp } from "$lib/app.svelte";
  import Button from "$lib/components/Button.svelte";
  import type { MainAction } from "$lib/components/Doorstep.svelte";
  import Panel from "$lib/components/Panel.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import { remedyFor } from "$lib/jobs/actions";
  import { isDamage } from "$lib/jobs/describe";
  import type { JobState } from "$lib/jobs/job.svelte";
  import { fileName } from "$lib/paths";
  import PasswordPanel from "../../../panels/PasswordPanel.svelte";
  import ProblemPanel from "../../../panels/ProblemPanel.svelte";
  import QuestionPanel from "../../../panels/QuestionPanel.svelte";
  import ResultPanel from "../../../panels/ResultPanel.svelte";
  import type { ArchiveState } from "../state.svelte";
  import ChangePasswordPanel from "./ChangePasswordPanel.svelte";
  import CommentPanel from "./CommentPanel.svelte";
  import EncodingPanel from "./EncodingPanel.svelte";
  import InformationPanel from "./InformationPanel.svelte";
  import ProgramPanel from "./ProgramPanel.svelte";

  interface Props {
    archive: ArchiveState;
  }
  let { archive }: Props = $props();

  const app = getApp();

  const job = $derived(archive.job);
  const panel = $derived(archive.panel);

  const close = () => (archive.panel = null);

  /** What to do about a job that did not go well. */
  function remedy(job: JobState): MainAction | undefined {
    const extracting = job.request.kind === "extract";
    return remedyFor(job, app.backend, {
      retry: extracting ? () => archive.extract() : undefined,
      elsewhere: extracting ? () => archive.extractElsewhere() : undefined,
    });
  }

  function titleOfDeletion(rows: Row[]): string {
    const { length: count, 0: first } = rows;
    if (count !== 1 || !first) return t("archive.deleteMany", { count });
    return t(first.folder ? "archive.deleteFolder" : "archive.deleteFile", { name: first.name });
  }

  function canRepair(job: JobState): boolean {
    const { error, problems } = job.result!;
    return job.request.kind !== "repair" && [...(error ? [error] : []), ...problems].some(isDamage);
  }
</script>

{#if job?.question}
  <QuestionPanel {job} />
{:else if panel?.kind === "password"}
  {const locked = $derived(archive.status === "locked")}
  <PasswordPanel
    name={archive.name}
    refusals={archive.refusals}
    hint={locked ? t("archive.namesHidden") : undefined}
    onunlock={(password, remember) => archive.unlock(password, remember)}
    onclose={() => (locked ? app.home() : close())}
  />
{:else if panel?.kind === "encoding"}
  <EncodingPanel {archive} onclose={close} />
{:else if panel?.kind === "information"}
  <InformationPanel {archive} onclose={close} />
{:else if panel?.kind === "comment"}
  <CommentPanel {archive} onclose={close} />
{:else if panel?.kind === "change-password"}
  <ChangePasswordPanel {archive} onclose={close} />
{:else if panel?.kind === "delete"}
  {const { rows, files } = $derived(panel)}
  <Panel
    title={titleOfDeletion(rows)}
    main={{
      label: files > 0 ? t("archive.deleteFiles", { count: files }) : t("archive.delete"),
      look: "danger",
      run: () => archive.delete(rows),
    }}
    closeLabel={t("common.cancel")}
    onclose={close}
  >
    <p>{t("archive.deleteForever")}</p>
  </Panel>
{:else if panel?.kind === "trash"}
  <Panel
    title={t("archive.trashQuestion", { name: archive.name })}
    main={{ label: t("archive.trashConfirm"), look: "danger", run: () => archive.trash() }}
    closeLabel={t("common.cancel")}
    onclose={close}
  >
    <p>{t("archive.trashHint")}</p>
  </Panel>
{:else if panel?.kind === "program"}
  <ProgramPanel {archive} row={panel.row} type={panel.type} onclose={close} />
{:else if panel?.kind === "dropped"}
  {const { paths, folder } = $derived(panel)}
  {const count = $derived(paths.length)}
  <Panel
    title={t("archive.droppedQuestion", { count })}
    main={{ label: t("archive.openDropped"), run: () => app.openArchives(paths) }}
    closeLabel={t("common.cancel")}
    closeAs="cross"
    onclose={close}
  >
    <p>{t("archive.droppedHint", { folder: fileName(folder) || archive.name })}</p>
    {#snippet actions()}
      <Button onclick={() => archive.add(paths, folder)}>{t("archive.add")}</Button>
    {/snippet}
  </Panel>
{:else if panel?.kind === "result"}
  <ResultPanel
    job={panel.job}
    main={remedy(panel.job)}
    onrepair={canRepair(panel.job) ? () => archive.repair() : undefined}
    onclose={() => archive.settle()}
  />
{:else if panel?.kind === "problem"}
  {const unopened = $derived(archive.status === "failed")}
  <ProblemPanel
    problem={panel.problem}
    main={unopened
      ? { label: t("archive.openAnother"), run: () => app.chooseArchive() }
      : undefined}
    onclose={() => (unopened ? app.home() : close())}
  />
{/if}

<style>
  p {
    max-width: 560px;
    color: var(--ink-soft);
  }
</style>
