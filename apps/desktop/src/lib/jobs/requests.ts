/** Jobs as the settings want them. */
import type { JobRequest, Settings } from "$lib/api/types";
import { fileName, joinPath } from "$lib/paths";
import type { Destination } from "$lib/places";

/** Extracts everything from archives, each in the way the settings say. */
export function extractAll(
  { extract }: Settings,
  archives: string[],
  destination: Destination,
): Extract<JobRequest, { kind: "extract" }> {
  return {
    kind: "extract",
    archives,
    entries: null,
    base: null,
    destination: destination.kind === "folder" ? destination.path : null,
    folder: extract.folder,
    conflicts: extract.conflicts,
    password: null,
    encoding: null,
    openFolder: extract.openFolder,
    trashArchive: extract.trashArchive,
  };
}

/** The same job with another folder for what it makes; null if it makes nothing. */
export function moveTo(request: JobRequest, folder: string): JobRequest | null {
  switch (request.kind) {
    case "extract":
    case "convert":
      return { ...request, destination: folder };
    case "create": {
      const { each, output } = request;
      return { ...request, output: each ? folder : joinPath(folder, fileName(output!)) };
    }
    default:
      return null;
  }
}
