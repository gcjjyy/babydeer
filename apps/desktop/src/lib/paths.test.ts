import { expect, test } from "vitest";
import { fileName, parentFolder, splitName, stem } from "./paths";

test("fileName and parentFolder understand both kinds of paths", () => {
  expect(fileName("/home/mina/photos.zip")).toBe("photos.zip");
  expect(fileName("C:\\Users\\mina\\Downloads\\")).toBe("Downloads");
  expect(fileName("/")).toBe("/");
  expect(parentFolder("/home/mina/photos.zip")).toBe("/home/mina");
  expect(parentFolder("C:\\photos.zip")).toBe("C:\\");
  expect(parentFolder("/photos.zip")).toBe("/");
  expect(parentFolder("src/lib/a.ts")).toBe("src/lib");
  expect(parentFolder("a.ts")).toBe("");
});

test("stem removes extensions that belong together", () => {
  expect(stem("backup.tar.gz")).toBe("backup");
  expect(stem("제주 여행.zip")).toBe("제주 여행");
  expect(stem(".bashrc")).toBe(".bashrc");
  expect(stem("README")).toBe("README");
});

test("splitName keeps what tells similar names apart", () => {
  expect(splitName("Panorama from the summit_0231.jpg")).toEqual([
    "Panorama from the summit_",
    "0231.jpg",
  ]);
  expect(splitName("제주도 여행 사진.jpg")).toEqual(["제주도 여행 사진", ".jpg"]);
  expect(splitName("Makefile")).toEqual(["Makefile", ""]);
  expect(splitName("a.ts")).toEqual(["a.ts", ""]);
});
