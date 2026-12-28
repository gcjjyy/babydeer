<script lang="ts">
  import Glyph from "$lib/components/Glyph.svelte";
  import { asProblem } from "$lib/api/problem";
  import { getApp } from "$lib/app.svelte";
  import Button from "$lib/components/Button.svelte";
  import HomeButton from "$lib/components/HomeButton.svelte";
  import LongName from "$lib/components/LongName.svelte";
  import { menuButton, type MenuEntry } from "$lib/components/popup.svelte";
  import SearchField from "$lib/components/SearchField.svelte";
  import { tooltip } from "$lib/components/tips.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import { preferences } from "$lib/preferences.svelte";
  import { keysOf } from "$lib/shortcuts";
  import type { ArchiveState } from "./state.svelte";

  interface Props {
    archive: ArchiveState;
    /** How much is inside. */
    summary: string;
    search?: HTMLInputElement;
    /** The user wants to go on in the list. */
    ondone: () => void;
  }
  let { archive, summary, search = $bindable(), ondone }: Props = $props();

  const app = getApp();
  const open = $derived(archive.status === "open");
  const busy = $derived(!open || archive.job?.running === true);

  function additions(): MenuEntry[] {
    return [
      {
        label: t("archive.addFiles"),
        icon: "addFile",
        keys: keysOf("add"),
        action: () => archive.addFiles(),
      },
      { label: t("archive.addFolder"), icon: "importFolder", action: () => archive.addFolder() },
      {
        label: t("archive.paste"),
        icon: "paste",
        keys: keysOf("paste"),
        action: () => archive.paste(),
      },
      "line",
      { label: t("archive.createFolder"), icon: "addFolder", action: () => archive.createFolder() },
    ];
  }

  let inspecting = $state(false);
  async function inspect(action: "scan" | "mount") {
    if (inspecting || !archive.archive) return;
    if (action === "scan" && app.startup.platform === "windows" && !archive.unlocked) {
      archive.askPassword(() => inspect(action));
      return;
    }
    inspecting = true;
    try {
      await app.backend.inspectArchive(archive.archive.id, action);
    } catch (error) {
      archive.panel = { kind: "problem", problem: asProblem(error) };
    } finally {
      inspecting = false;
    }
  }

  function more(): MenuEntry[] {
    const content = archive.archive;
    return [
      {
        label: t("archive.test"),
        icon: "verify",
        keys: keysOf("test"),
        disabled: busy,
        action: () => archive.test(),
      },
      {
        label: t("archive.convert"),
        icon: "convert",
        disabled: busy,
        action: () => archive.convert(),
      },
      {
        label: t("settings.safeFolder"),
        icon: "addFolder",
        disabled: !archive.canExtract,
        action: () => archive.extract(true),
      },
      ...(content?.canMount
        ? [
            {
              label: t("settings.mount"),
              icon: "disc" as const,
              disabled: busy || inspecting,
              action: () => void inspect("mount"),
            },
          ]
        : []),
      {
        label: t("settings.scan"),
        icon: "scan",
        disabled: busy || inspecting || archive.isInside || (content?.volumes.length ?? 0) > 1,
        action: () => void inspect("scan"),
      },
      {
        label: t("archive.repair"),
        icon: "repair",
        disabled: busy,
        action: () => archive.repair(),
      },
      "line",
      {
        label: t(content?.encrypted ? "archive.changePassword" : "archive.setPassword"),
        icon: "key",
        disabled: !archive.canChangePassword,
        action: () => archive.askNewPassword(),
      },
      {
        label: t("archive.comment"),
        icon: "comment",
        disabled: busy || !(content?.canComment || content?.comment),
        action: () => (archive.panel = { kind: "comment" }),
      },
      {
        label: t("archive.encoding"),
        icon: "encoding",
        disabled: busy || content?.encoding === null,
        action: () => (archive.panel = { kind: "encoding" }),
      },
      "line",
      {
        label: t("archive.information"),
        icon: "info",
        disabled: !open,
        action: () => (archive.panel = { kind: "information" }),
      },
      {
        label: t("hash.title"),
        icon: "fingerprint",
        disabled: busy,
        action: () => archive.showChecksums(),
      },
      "line",
      {
        label: t("archive.showFolders"),
        icon: "tree",
        keys: keysOf("folders"),
        checked: preferences.tree,
        action: () => (preferences.tree = !preferences.tree),
      },
      {
        label: t("common.settings"),
        icon: "settings",
        keys: keysOf("settings"),
        action: () => app.show({ name: "settings", page: null }),
      },
      "line",
      {
        label: t("archive.trash"),
        icon: "trash",
        danger: true,
        disabled: archive.isInside || archive.job?.running === true,
        action: () => (archive.panel = { kind: "trash" }),
      },
    ];
  }
</script>

<HomeButton onclick={() => app.home()} />
<div class="title">
  <h1><span {@attach tooltip(() => archive.path)}><LongName name={archive.name} /></span></h1>
  {#if open && summary}<p class="numbers">{summary}</p>{/if}
</div>

{#if open}
  <div class="search">
    <SearchField
      label={t("archive.search")}
      value={archive.query}
      keys={keysOf("search")}
      bind:input={search}
      oninput={(query) => archive.search(query)}
      onkeydown={(event) => {
        if (!["Enter", "ArrowDown", "Escape"].includes(event.key)) return;
        event.preventDefault();
        if (event.key !== "Escape" && archive.list.length > 0) archive.list.select(0);
        ondone();
      }}
    />
  </div>
  <Button
    look="quiet"
    label={t("archive.filters")}
    aria-expanded={archive.showFilters}
    aria-pressed={archive.filtered}
    onclick={() => (archive.showFilters = !archive.showFilters)}
  >
    <Glyph name="filters" />
  </Button>
  {#if archive.archive?.canEdit}
    <Button look="quiet" disabled={busy} {@attach menuButton(additions)}>
      <Glyph name="add" />{t("archive.add")}
    </Button>
  {/if}
  <div class="toggle">
    <Button
      look="quiet"
      label={t("archive.preview")}
      keys={keysOf("preview")}
      aria-pressed={preferences.preview}
      onclick={(event) => {
        preferences.preview = !preferences.preview;
        if (event.detail > 0) ondone();
      }}
    >
      <Glyph name="preview" />
    </Button>
  </div>
{/if}
<Button look="quiet" label={t("common.more")} {@attach menuButton(more, { align: "end" })}>
  <Glyph name="more" />
</Button>

<style>
  .title {
    flex: 1;
    min-width: 0;
  }

  h1 {
    display: flex;
    font: var(--title);
    line-height: 20px;
  }

  p {
    overflow: hidden;
    font: var(--small);
    color: var(--ink-soft);
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  h1 span {
    min-width: 0;
  }

  .search {
    flex: 0 1 240px;
    min-width: 140px;
  }

  @media (max-width: 759px) {
    .search {
      flex-basis: 180px;
    }

    .toggle {
      display: none;
    }
  }
</style>
