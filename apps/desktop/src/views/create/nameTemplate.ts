/** The engine validates the same grammar when importing and saving settings. */
export function validTemplate(pattern: string): boolean {
  if (pattern.trim() !== pattern || [...pattern].length > 128) return false;
  const parts = pattern.split("{name}");
  return (
    parts.length === 2 &&
    parts.every((part) => !/[\p{Cc}<>:"/\\|?*{}%]/u.test(part.replace(/%[YymdHMS%]/g, "")))
  );
}

export function previewName(pattern: string, name: string, now = new Date()): string {
  const two = (n: number) => String(n).padStart(2, "0");
  const tokens: Record<string, string> = {
    "{name}": name,
    "%Y": String(now.getFullYear()),
    "%y": two(now.getFullYear() % 100),
    "%m": two(now.getMonth() + 1),
    "%d": two(now.getDate()),
    "%H": two(now.getHours()),
    "%M": two(now.getMinutes()),
    "%S": two(now.getSeconds()),
    "%%": "%",
  };
  return pattern.replace(/\{name\}|%[YymdHMS%]/g, (key) => tokens[key]!);
}
