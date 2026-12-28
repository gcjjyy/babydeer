<!--
@component
What became of every answer, and what only the user can do.
-->
<script lang="ts">
  import Glyph from "$lib/components/Glyph.svelte";
  import { advise, headline } from "$lib/api/problem";
  import CopyDetails from "$lib/components/CopyDetails.svelte";
  import FileTypeHelp from "$lib/components/FileTypeHelp.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import type { Outcome, SetupState } from "./state.svelte";

  interface Props {
    setup: SetupState;
  }
  let { setup }: Props = $props();

  const title = $derived.by(() => {
    if (setup.working) return t("setup.working");
    if (setup.problem) return headline(setup.problem);
    const incomplete = setup.refused.length > 0 || setup.outcomes.some((outcome) => !outcome.done);
    return t(incomplete ? "setup.almostReady" : "setup.ready");
  });

  function describe({ id, done }: Outcome): string {
    if (id === "files") return t("setup.doneFiles", { count: setup.count });
    if (id === "menu" && setup.app.startup.platform === "macos")
      return t(done ? "setup.finderMenu" : "setup.failedFinderMenu");
    if (id === "menu") return t(done ? "setup.doneMenu" : "setup.failedMenu");
    return t(done ? "setup.doneTerminal" : "setup.failedTerminal");
  }

  const refused = $derived(setup.refused.map((type) => type.name).join(", "));
</script>

<svelte:window onfocus={() => setup.lookAgain()} />

<div aria-live="polite">
  <h1>{title}</h1>
  {#if setup.problem}
    <p class="why">{advise(setup.problem)}</p>
    <CopyDetails problems={[setup.problem]} />
  {:else if !setup.working}
    <p class="why">{t("setup.readyWhy")}</p>
    <ul>
      <li><Glyph name="check" />{t("setup.doneAnswers")}</li>
      {#each setup.outcomes as outcome (outcome.id)}
        <li class={{ failed: !outcome.done }}>
          {#if outcome.done}<Glyph name="check" />{:else}<Glyph name="close" />{/if}{describe(
            outcome,
          )}
        </li>
      {/each}
    </ul>
    {#if setup.refused.length > 0}
      <section>
        <h2>{t("setup.confirmFiles", { types: refused })}</h2>
        <FileTypeHelp />
      </section>
    {/if}
  {/if}
</div>

<style>
  h1 {
    font: var(--question);
    letter-spacing: -0.01em;
    text-wrap: balance;
  }

  .why {
    margin: 4px 0 20px;
    color: var(--ink-soft);
  }

  ul {
    display: grid;
    gap: 12px;
  }

  li {
    display: flex;
    align-items: center;
    gap: 10px;
  }

  li :global(svg) {
    color: var(--indigo);
  }

  .failed :global(svg) {
    color: var(--safflower);
  }

  section {
    display: grid;
    justify-items: start;
    gap: 4px;
    margin-top: 20px;
    padding-top: 16px;
    border-top: 1px solid var(--seam);
  }

  h2 {
    font: inherit;
    font-weight: 600;
  }

  section :global(.button) {
    margin-top: 8px;
  }
</style>
