import type { KindShare } from "$lib/api/types";
import { formatSize } from "$lib/i18n/format";
import { t } from "$lib/i18n/index.svelte";

/** "Images: 31 files, 2.4 MB", without the size if the archive does not tell any. */
export function describeKind(share: KindShare, all: readonly KindShare[]): string {
  const kind = t(`kinds.${share.kind}`);
  const files = t("common.files", { count: share.files });
  if (all.every(({ size }) => size === 0)) return t("common.kindCount", { kind, files });
  return t("common.kindSummary", { kind, files, size: formatSize(share.size) });
}
