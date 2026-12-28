<!--
@component
Copies the technical side of problems, for whoever is asked for help.
-->
<script lang="ts">
  import { details } from "$lib/api/problem";
  import type { Problem } from "$lib/api/types";
  import { getApp } from "$lib/app.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import Button from "./Button.svelte";

  interface Props {
    problems: readonly Problem[];
  }
  let { problems }: Props = $props();

  const { backend } = getApp();
  let copied = $state(false);

  async function copy() {
    await backend.copyText(details(problems));
    copied = true;
  }
</script>

<Button onclick={copy}>{t(copied ? "jobs.detailsCopied" : "jobs.copyDetails")}</Button>
