<!--
@component
All settings on a few pages. Changes take effect at once, any setting is found by its
words, and every page can go back to how it was after the installation.
-->
<script lang="ts">
  import type { Component } from "svelte";
  import { getApp } from "$lib/app.svelte";
  import Button from "$lib/components/Button.svelte";
  import Frame from "$lib/components/Frame.svelte";
  import Message from "$lib/components/Message.svelte";
  import SearchField from "$lib/components/SearchField.svelte";
  import ViewHeader from "$lib/components/ViewHeader.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import { isAction, keysOf } from "$lib/shortcuts";
  import ProblemPanel from "../../panels/ProblemPanel.svelte";
  import { PAGE_IDS, type PageId } from "./pages";
  import About from "./pages/About.svelte";
  import Compressing from "./pages/Compressing.svelte";
  import Extracting from "./pages/Extracting.svelte";
  import Files from "./pages/Files.svelte";
  import General from "./pages/General.svelte";
  import Menu from "./pages/Menu.svelte";
  import Passwords from "./pages/Passwords.svelte";
  import Terminal from "./pages/Terminal.svelte";
  import SavedPasswordPanel from "./SavedPasswordPanel.svelte";
  import { setSettings, SettingsState } from "./state.svelte";

  interface Props {
    /** Page to begin with. */
    page: string | null;
  }
  let { page }: Props = $props();

  const app = getApp();
  // svelte-ignore state_referenced_locally (another page gets another view)
  const settings = setSettings(new SettingsState(app, page));
  const { passwords } = settings;

  const CONTENT: Record<PageId, Component> = {
    general: General,
    files: Files,
    menu: Menu,
    extract: Extracting,
    create: Compressing,
    passwords: Passwords,
    terminal: Terminal,
    about: About,
  };

  let search: HTMLInputElement | undefined = $state();
  let content: HTMLElement | undefined = $state();

  const searching = $derived(settings.found !== null);

  function open(page: PageId) {
    settings.open(page);
    content?.scrollTo(0, 0);
  }

  function onkeydown(event: KeyboardEvent) {
    if (event.defaultPrevented || !isAction(event, "search")) return;
    event.preventDefault();
    search?.focus();
    search?.select();
  }
</script>

<svelte:window {onkeydown} />

{#snippet panel()}
  {#if passwords.asking}
    <SavedPasswordPanel asking={passwords.asking} />
  {:else if settings.problem}
    <ProblemPanel problem={settings.problem} onclose={() => (settings.problem = null)} />
  {/if}
{/snippet}

<Frame panel={passwords.asking || settings.problem ? panel : undefined}>
  {#snippet header()}
    <ViewHeader title={t("settings.title")} onback={() => app.back()} />
  {/snippet}
  <div class="settings">
    <nav aria-label={t("settings.pages")}>
      <SearchField
        label={t("settings.search")}
        value={settings.query}
        oninput={(text) => (settings.query = text)}
        keys={keysOf("search")}
        bind:input={search}
      />
      <ul>
        {#each PAGE_IDS as id (id)}
          <li>
            <button
              type="button"
              aria-current={!searching && settings.page === id ? "page" : undefined}
              onclick={() => open(id)}
            >
              {t(`settings.page_${id}`)}
            </button>
          </li>
        {/each}
      </ul>
    </nav>
    <div class="content" bind:this={content}>
      {#if searching}
        {#each settings.foundPages as id (id)}
          {const Page = $derived(CONTENT[id])}
          <section aria-labelledby="page-{id}">
            <div class="top"><h2 id="page-{id}">{t(`settings.page_${id}`)}</h2></div>
            <Page />
          </section>
        {:else}
          <Message
            title={t("settings.nothingFound", { text: settings.query.trim() })}
            text={t("settings.nothingFoundHint")}
          />
        {/each}
      {:else}
        {const Page = $derived(CONTENT[settings.page])}
        <section aria-labelledby="page">
          <div class="top">
            <h2 id="page">{t(`settings.page_${settings.page}`)}</h2>
            {#if settings.canUndo}
              <Button look="quiet" onclick={() => settings.undo()}>{t("settings.undo")}</Button>
            {:else if settings.changed}
              <Button look="quiet" onclick={() => settings.reset()}>{t("settings.reset")}</Button>
            {/if}
          </div>
          <Page />
        </section>
      {/if}
    </div>
  </div>
</Frame>

<style>
  .settings {
    display: grid;
    flex: 1;
    grid-template-columns: 216px minmax(0, 1fr);
    min-height: 0;
  }

  nav {
    padding: 12px 8px 12px var(--margin);
    overflow-y: auto;
  }

  ul {
    margin-top: 12px;
  }

  nav button {
    width: 100%;
    min-height: var(--row);
    padding: 6px 12px;
    border-radius: var(--round);
    font-weight: 500;
  }

  nav button:hover {
    background: var(--hover);
  }

  nav button[aria-current] {
    background: var(--chosen);
    color: var(--forest);
    font-weight: 650;
  }

  .content {
    display: flex;
    flex-direction: column;
    padding: 0 clamp(16px, 4vw, 48px) 24px;
    overflow-y: auto;
  }

  section {
    width: 100%;
    max-width: 680px;
  }

  .top {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 16px;
    min-height: var(--row);
    margin-block: 10px 12px;
  }

  .top :global(.button) {
    margin-inline-end: -12px;
  }

  h2 {
    font: 700 20px/28px var(--font);
    letter-spacing: -0.01em;
  }

  @media (max-width: 719px) {
    .settings {
      grid-template-columns: 184px minmax(0, 1fr);
    }
  }
</style>
