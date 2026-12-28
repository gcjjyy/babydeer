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
  }
  let { job }: Props = $props();
</script>

<div class="job">
  <ProgressBar
    label={describeJob(job.request)}
    done={job.done}
    paused={job.paused}
    stopped={!job.running && job.result?.outcome !== "done"}
  />
  <JobProgress {job} />
</div>

<style>
  .job {
    display: grid;
    flex: none;
    align-content: center;
    gap: 7px;
    height: 52px;
    padding-bottom: 6px;
  }
</style>
