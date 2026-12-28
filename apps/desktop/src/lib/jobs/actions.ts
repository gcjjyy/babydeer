/** What the doorstep offers while a job is running and after it. */
import type { Backend } from "$lib/api/types";
import type { MainAction } from "$lib/components/Doorstep.svelte";
import { t } from "$lib/i18n/index.svelte";
import type { JobState } from "./job.svelte";

/** Undefined if there is nothing to show; then the view decides itself. */
export function mainActionOf(job: JobState, backend: Backend): MainAction | undefined {
  if (job.running) return { label: t("common.cancel"), look: "plain", run: () => job.cancel() };
  const output = job.result?.outputs[0];
  return output ? { label: t("jobs.showInFolder"), run: () => backend.reveal(output) } : undefined;
}

interface Ways {
  retry?: (() => void) | undefined;
  /** Lets the user choose another folder first. */
  elsewhere?: (() => void) | undefined;
}

/** What to do about a job that did not go well. */
export function remedyFor(job: JobState, backend: Backend, ways: Ways): MainAction | undefined {
  const { error } = job.result!;
  const { retry, elsewhere } = ways;
  if (error && elsewhere && ["disk_full", "permission_denied"].includes(error.code)) {
    return { label: t("jobs.chooseOtherFolder"), run: elsewhere };
  }
  if (error && retry) return { label: t("jobs.tryAgain"), run: retry };
  return mainActionOf(job, backend);
}
