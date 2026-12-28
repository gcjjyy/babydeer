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
    label={describeJob(job.request)}
    done={job.done}
    paused={job.paused}
    stopped={!job.running && job.result?.outcome !== "done"}
  />
  <JobProgress {job} {compact} />
</div>

<style>
  .job {
    display: grid;
    flex: none;
    align-content: center;
    gap: 7px;
    min-height: 52px;
    grid-template-columns: minmax(0, 1fr);
    padding-block: 3px 6px;
  }
</style>
