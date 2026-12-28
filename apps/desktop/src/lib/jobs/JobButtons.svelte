<!--
@component
Secondary buttons on the doorstep for a job: pause while it is running, and a way
to go on after it.
-->
<script lang="ts">
  import Glyph from "$lib/components/Glyph.svelte";
  import Button from "$lib/components/Button.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import type { JobState } from "./job.svelte";

  interface Props {
    job: JobState;
    /** The result has been seen. */
    onsettle: () => void;
  }
  let { job, onsettle }: Props = $props();
</script>

{#if job.running}
  <Button onclick={() => job.togglePause()}>{t(job.paused ? "jobs.resume" : "jobs.pause")}</Button>
{:else if job.result?.outputs.length}
  <Button look="quiet" label={t("common.dismiss")} onclick={onsettle}>
    <Glyph name="close" />
  </Button>
{/if}
