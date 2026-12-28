/** Folders everybody has are called what the system calls them, not what they are on the disk. */
import type { Settings, Startup } from "$lib/api/types";
import { t } from "$lib/i18n/index.svelte";
import { fileName } from "$lib/paths";

/** Next to where something is, or a certain folder. */
export type Destination = Settings["extract"]["destination"];

let places: Startup["places"] = { downloads: null, documents: null, desktop: null };

export function setPlaces(known: Startup["places"]): void {
  places = known;
}

export function placeName(folder: string): string {
  if (folder === places.downloads) return t("common.downloads");
  if (folder === places.documents) return t("common.documents");
  if (folder === places.desktop) return t("common.desktop");
  return fileName(folder);
}
