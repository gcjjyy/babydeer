import type { SearchRequest } from "$lib/api/types";

export function emptyFilters() {
  return {
    content: "",
    unit: 1,
    minimum: undefined as number | undefined,
    maximum: undefined as number | undefined,
    from: "",
    through: "",
  };
}

export type Filters = ReturnType<typeof emptyFilters>;

export function active(filters: Filters): boolean {
  return Boolean(
    filters.content ||
    filters.from ||
    filters.through ||
    filters.minimum !== undefined ||
    filters.maximum !== undefined,
  );
}

// The end of the last day is the next local midnight, even at a DST change.
function midnight(day: string, next = false): number | null {
  if (!day) return null;
  const date = new Date(day + "T00:00:00");
  if (next) date.setDate(date.getDate() + 1);
  return date.getTime();
}

export function bounds(
  filters: Filters,
): Pick<SearchRequest, "content" | "minSize" | "maxSize" | "modifiedFrom" | "modifiedUntil"> {
  const { unit, minimum, maximum, from, through, content } = filters;
  return {
    content,
    minSize: minimum === undefined ? null : Math.ceil(minimum * unit),
    maxSize: maximum === undefined ? null : Math.floor(maximum * unit),
    modifiedFrom: midnight(from),
    modifiedUntil: midnight(through, true),
  };
}
