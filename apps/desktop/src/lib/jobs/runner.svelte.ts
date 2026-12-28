/** The job of a view, from its start until somebody has seen the result. */
import type { Backend, JobRequest, JobResult } from "$lib/api/types";
import { JobState } from "./job.svelte";

export class JobRunner {
  job: JobState | null = $state.raw(null);

  constructor(readonly backend: Backend) {}

  get running(): boolean {
    return this.job?.running ?? false;
  }

  /** It did not go well, which takes more words than there is room for on the doorstep. */
  get trouble(): boolean {
    const outcome = this.job?.result?.outcome;
    return outcome === "failed" || outcome === "incomplete";
  }

  /** Null if another job is running. `name` is what the job is about, usually an archive. */
  async run(request: JobRequest, name: string): Promise<JobResult | null> {
    if (this.running) return null;
    this.job = new JobState(request, name);
    return this.job.run(this.backend);
  }

  /** The result has been seen. */
  settle(): void {
    if (!this.running) this.job = null;
  }
}
