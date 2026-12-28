<!--
@component
Where files go: next to where they are, a folder everybody has, one that was used
lately, or any other. On the doorstep, or in a form.
-->
<script lang="ts">
  import { getApp } from "$lib/app.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import { placeName, type Destination } from "$lib/places";
  import { preferences } from "$lib/preferences.svelte";
  import DoorstepField from "./DoorstepField.svelte";
  import DropDown from "./DropDown.svelte";
  import type { MenuEntry } from "./popup.svelte";

  interface Props {
    label: string;
    value: Destination;
    /** The folder next to the files; null if they are in more than one. */
    beside: string | null;
    /** What to call it, e.g. "Next to the archive". */
    besideLabel: string;
    onchange: (value: Destination) => void;
    /** Title of the dialog for choosing another folder. */
    title: string;
    look?: "doorstep" | "field";
  }
  let { label, value, beside, besideLabel, onchange, title, look = "doorstep" }: Props = $props();

  const app = getApp();
  const { places } = app.startup;

  const folder = $derived(value.kind === "folder" ? value.path : beside);
  const name = $derived(folder === null ? besideLabel : placeName(folder));
  const detail = $derived(folder ?? besideLabel);

  function entries(): MenuEntry[] {
    const elsewhere = (place: string | null) => place !== null && place !== beside;
    const known = [places.downloads, places.desktop].filter(elsewhere) as string[];
    const lately = preferences.folders.filter((f) => elsewhere(f) && !known.includes(f));
    const entry = (path: string): MenuEntry => ({
      label: placeName(path),
      note: path,
      radio: true,
      checked: folder === path,
      action: () => onchange({ kind: "folder", path }),
    });
    return [
      {
        label: besideLabel,
        ...(beside !== null && { note: beside }),
        radio: true,
        checked: folder === beside,
        action: () => onchange({ kind: "beside" }),
      },
      ...known.map(entry),
      ...(lately.length > 0 ? [{ heading: t("common.usedLately") }, ...lately.map(entry)] : []),
      "line",
      { label: t("common.otherFolder"), action: choose },
    ];
  }

  async function choose() {
    const path = await app.chooseFolder(title, folder);
    if (path) onchange({ kind: "folder", path });
  }
</script>

{#if look === "field"}
  <DropDown {label} hideLabel value={name} {detail} {entries} />
{:else}
  <DoorstepField icon="folder" {label} value={name} {detail} {entries} />
{/if}
