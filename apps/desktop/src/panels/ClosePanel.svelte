<!--
@component
The window is to be closed while a job is running in it.
-->
<script lang="ts">
  import { getApp } from "$lib/app.svelte";
  import Panel from "$lib/components/Panel.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import type { JobState } from "$lib/jobs/job.svelte";

  interface Props {
    job: JobState;
  }
  let { job }: Props = $props();

  const app = getApp();

  async function stop() {
    // What was only half done has to be cleaned up before the window is gone.
    await job.stop();
    app.close();
  }
</script>

<Panel
  title={t("jobs.stopQuestion")}
  main={{ label: t("jobs.stopAndClose"), look: "danger", run: stop }}
  closeLabel={t("jobs.goOn")}
  onclose={() => (app.closing = false)}
>
  <p>{t("jobs.stopHint", { name: job.name })}</p>
</Panel>

<style>
  p {
    color: var(--ink-soft);
  }
</style>
