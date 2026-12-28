import { render } from "svelte/server";
import { expect, test } from "vitest";
import Glyph from "./Glyph.svelte";

test("toolbar artwork leaves the accessible name to its button", () => {
  const { body } = render(Glyph, { props: { name: "settings" } });
  expect(body).toContain('aria-hidden="true"');
  expect(body).not.toContain('role="img"');
});

test("a lock in the file list announces its localized meaning", () => {
  const { body } = render(Glyph, {
    props: { name: "lock", size: 12, "aria-label": "암호화됨" },
  });
  expect(body).toContain('width="12"');
  expect(body).toContain('role="img"');
  expect(body).toContain('aria-label="암호화됨"');
  expect(body).not.toContain("aria-hidden");
});
