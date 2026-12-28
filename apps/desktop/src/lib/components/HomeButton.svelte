<!--
@component
The fawn at the beginning of every header leads back to the start. A running
job has to be cancelled first, on the doorstep.
-->
<script lang="ts">
  import { t } from "$lib/i18n/index.svelte";
  import { isBusy } from "$lib/jobs/job.svelte";
  import Button from "./Button.svelte";
  import FawnMark from "./FawnMark.svelte";

  interface Props {
    onclick: () => void;
  }
  let { onclick }: Props = $props();
</script>

<Button look="quiet" label={t("common.home")} disabled={isBusy()} {onclick}><FawnMark /></Button>
