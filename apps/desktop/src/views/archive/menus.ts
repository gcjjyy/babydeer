/** What can be done with the files of the list. */
import type { MenuEntry } from "$lib/components/popup.svelte";
import { t } from "$lib/i18n/index.svelte";
import { keysOf } from "$lib/shortcuts";
import type { ArchiveState } from "./state.svelte";

/** For what is selected, or for the folder if nothing is. */
export function rowMenu(archive: ArchiveState): MenuEntry[] {
  const { rows } = archive.selected;
  const [first] = rows;
  if (!first) return folderMenu(archive);
  const one = rows.length === 1;
  const busy = archive.job?.running === true;

  const menu: MenuEntry[] = [
    {
      label: archive.extractLabel,
      keys: keysOf("extract"),
      disabled: !archive.canExtract,
      action: () => archive.extract(),
    },
  ];
  if (one) {
    menu.unshift({
      label: t("archive.open"),
      keys: "Enter",
      action: () => archive.openRow(first),
    });
    if (archive.searching) {
      menu.push({
        label: t("archive.showInItsFolder"),
        action: () => archive.showInItsFolder(first),
      });
    }
  }
  menu.push(
    "line",
    {
      label: t("archive.copy"),
      keys: keysOf("copy"),
      disabled: busy,
      action: () => archive.copy(),
    },
    {
      label: t("archive.copyNames", { count: rows.length }),
      action: () => archive.copyNames(),
    },
    { label: t("hash.title"), disabled: busy, action: () => archive.showChecksums() },
  );
  if (archive.canEdit) {
    menu.push(
      "line",
      {
        label: t("archive.rename"),
        keys: keysOf("rename"),
        disabled: !one,
        action: () => archive.rename(),
      },
      {
        label: t("archive.delete"),
        keys: keysOf("remove"),
        danger: true,
        action: () => archive.askDelete(),
      },
    );
  }
  return menu;
}

export function folderMenu(archive: ArchiveState): MenuEntry[] {
  if (!archive.canEdit || archive.searching) return [];
  return [
    { label: t("archive.addFiles"), keys: keysOf("add"), action: () => archive.addFiles() },
    { label: t("archive.addFolder"), action: () => archive.addFolder() },
    { label: t("archive.paste"), keys: keysOf("paste"), action: () => archive.paste() },
    "line",
    { label: t("archive.createFolder"), action: () => archive.createFolder() },
  ];
}
