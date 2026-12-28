/** Paths on disk, with "/" or "\", and inside archives, always with "/". */

/** Bidi overrides and line breaks must never disguise a name in the history.
 * Keep the actual path intact for the file manager. */
export function visiblePath(text: string): string {
  return text.replace(
    /[\p{Cc}\p{Bidi_Control}\p{Zl}\p{Zp}]/gu,
    (c) => "\\u{" + c.codePointAt(0)!.toString(16) + "}",
  );
}

/** Last component: "/home/mina/a.zip" → "a.zip". */
export function fileName(path: string): string {
  const trimmed = path.replace(/[\\/]+$/, "");
  return trimmed.slice(lastSeparator(trimmed) + 1) || path;
}

/** The folder something is in; "" at the top of an archive. */
export function parentFolder(path: string): string {
  const at = lastSeparator(path);
  // The root of a disk keeps its separator.
  return at === 0 || path[at - 1] === ":" ? path.slice(0, at + 1) : path.slice(0, Math.max(0, at));
}

function lastSeparator(path: string): number {
  return Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\"));
}

/**
 * The folder of an archive. One inside of another archive has the path of that one in
 * front; `inside` are the names of the archives around it, outermost first.
 */
export function folderOnDisk(path: string, inside: readonly string[] = []): string {
  const [outermost] = inside;
  if (outermost === undefined) return parentFolder(path);
  const parts = path.split(/[\\/]/);
  const outer = parts.slice(0, parts.indexOf(outermost) + 1).join("/").length;
  return parentFolder(path.slice(0, outer));
}

/** "/home/mina" and "a.zip" → "/home/mina/a.zip", with the separator the folder uses. */
export function joinPath(folder: string, name: string): string {
  const separator = folder.includes("\\") ? "\\" : "/";
  return /[\\/]$/.test(folder) ? folder + name : folder + separator + name;
}

/** Name without the extension: "backup.tar.gz" → "backup". */
export function stem(name: string): string {
  return name.replace(/(\.tar)?\.[^.]{1,8}$/i, "") || name;
}

/**
 * Splits a name so that the end survives when it is too long for its place:
 * "Panorama from the summit_0231.jpg" becomes "Panorama from the sum…0231.jpg".
 */
export function splitName(name: string, keep?: number): [start: string, end: string] {
  const end = keep ? name.slice(-keep) : (/[\w-]{0,4}\.\w{1,8}$/.exec(name)?.[0] ?? "");
  return end.length < name.length ? [name.slice(0, name.length - end.length), end] : [name, ""];
}
