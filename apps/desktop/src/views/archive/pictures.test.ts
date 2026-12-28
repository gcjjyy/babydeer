import { describe, expect, test } from "vitest";
import type { Row } from "$lib/api/types";
import { isPicture, mostlyPictures, resize, resolution } from "./pictures";

const file = (name: string, kind: Row["kind"] = "image") => ({ name, kind, folder: false }) as Row;

describe("isPicture", () => {
  test("only what the web view can show", () => {
    expect(isPicture(file("Beach.JPG"), "windows")).toBe(true);
    expect(isPicture(file("scan.tiff"), "windows")).toBe(true);
    expect(isPicture(file("layout.PSD"), "linux")).toBe(true);
    expect(isPicture(file("scan.tiff"), "macos")).toBe(true);
    expect(isPicture(file("letter.docx", "document"), "linux")).toBe(false);
    expect(isPicture({ ...file("photos.jpg"), folder: true }, "linux")).toBe(false);
  });
});

describe("resize", () => {
  test("goes to the next size, but not beyond the last", () => {
    expect(resize(144, 1)).toBe(176);
    expect(resize(144, -1)).toBe(120);
    expect(resize(320, 1)).toBe(320);
    expect(resize(72, -1)).toBe(72);
    expect(resize(264, 0)).toBe(144);
  });

  test("copes with a size that is not among them", () => {
    expect(resize(150, 1)).toBe(176);
    expect(resize(1000, -1)).toBe(320);
  });
});

test("thumbnails are sharp, but made in few sizes", () => {
  expect(resolution(144, 1)).toBe(160);
  expect(resolution(144, 1.5)).toBe(320);
  expect(resolution(176, 2)).toBe(640);
  expect(resolution(320, 3)).toBe(960);
});

test("auto view needs several previewable images and a majority in the folder", () => {
  const photos = ["a.png", "b.gif", "c.jpg"].map((name) => file(name));
  const documents = ["a.txt", "b.txt", "c.txt"].map((name) => file(name, "document"));
  expect(mostlyPictures(photos, "linux")).toBe(true);
  expect(mostlyPictures(photos.slice(0, 2), "linux")).toBe(false);
  expect(mostlyPictures([...photos, ...documents], "linux")).toBe(false);
  expect(mostlyPictures([...photos, ...documents.slice(0, 2)], "linux")).toBe(true);
  expect(mostlyPictures([...photos, ...documents, file("d.heic")], "macos")).toBe(true);
});
