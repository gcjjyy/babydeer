<!--
@component
Takes the place of strip and legend while a job is running.
-->
<script lang="ts">
  import ProgressBar from "$lib/components/ProgressBar.svelte";
  import { describeJob } from "./describe";
  import type { JobState } from "./job.svelte";
  import JobProgress from "./JobProgress.svelte";

  interface Props {
    job: JobState;
    compact?: boolean;
  }
  let { job, compact = false }: Props = $props();
</script>

<div class="job">
  <ProgressBar
    fawn
    label={describeJob(job.request)}
    done={job.done}
    paused={job.paused}
    stopped={!job.running && job.result?.outcome !== "done"}
  />
  <JobProgress {job} {compact} />
</div>

<style>
  .job {
    flex: none;
    padding-bottom: 4px;
  }
</style>
