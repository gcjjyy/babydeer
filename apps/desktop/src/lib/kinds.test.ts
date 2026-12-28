import { expect, test } from "vitest";
import { kindOf } from "./kinds";

test("kindOf looks at the extension only", () => {
  expect(kindOf("Photos/IMG_2031.JPG")).toBe("image");
  expect(kindOf("보고서.hwpx")).toBe("document");
  expect(kindOf("backup.tar.gz")).toBe("archive");
  for (const name of ["old.HA", "disc.LCD", "disk.vhd"]) {
    expect(kindOf(name)).toBe("archive");
  }
  expect(kindOf("src.rs/README")).toBe("other");
  expect(kindOf("Makefile")).toBe("other");
  expect(kindOf("notes.")).toBe("other");
});
