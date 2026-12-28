/** Problems reported by the backend. */
import { t, type Key } from "../i18n/index.svelte";
import type { Problem } from "./types";

/** What a failed call of the backend ends with. */
export function asProblem(error: unknown): Problem {
  if (typeof error === "object" && error !== null && "message" in error && "code" in error) {
    if (typeof error.code === "string") return error as Problem;
  }
  return { code: "internal_error", message: String(error), path: null };
}

/** What happened, for people. */
export function explain(problem: Problem): string {
  return translate(problem.code, "") ?? t("errors.internal_error");
}

/** The same without the full stop, for titles. */
export function headline(problem: Problem): string {
  return explain(problem).replace(/[.。]$/, "");
}

/** What to do next. Null if there is nothing to do, as after most warnings. */
export function advise(problem: Problem): string | null {
  if (translate(problem.code, "") === null) return t("errors.internal_error_hint");
  return translate(problem.code, "_hint");
}

function translate(code: string, suffix: string): string | null {
  const key = `errors.${code}${suffix}` as Key;
  const text = t(key);
  return text === key ? null : text;
}

/** Everything that helps to find the cause, for "Copy details". */
export function details(problems: readonly Problem[]): string {
  return problems
    .map(({ code, message, path }) => [path, code, message].filter(Boolean).join(": "))
    .join("\n");
}
