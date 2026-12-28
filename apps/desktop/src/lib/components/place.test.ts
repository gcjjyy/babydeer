import { describe, expect, test } from "vitest";
import { place } from "./place";

const view = { width: 960, height: 640 };
const popup = { width: 200, height: 160 };
const button = { x: 300, y: 100, width: 80, height: 32 };

describe("place", () => {
  test("puts a menu below its button", () => {
    const options = { prefer: "below", align: "left", gap: 4 } as const;
    expect(place(button, popup, view, options)).toEqual({ x: 300, y: 136 });
    expect(place(button, popup, view, { ...options, align: "right" }).x).toBe(180);
    expect(place(button, popup, view, { ...options, align: "center" }).x).toBe(240);
  });

  test("opens upwards from the doorstep", () => {
    const low = { ...button, y: 590 };
    expect(place(low, popup, view, { prefer: "below", align: "left", gap: 4 }).y).toBe(426);
  });

  test("stays inside the window", () => {
    const corner = { x: 950, y: 5, width: 0, height: 0 };
    expect(place(corner, popup, view, { prefer: "above", align: "left", gap: 0 })).toEqual({
      x: 752,
      y: 8,
    });
  });

  test("prefers the start if there is no room at all", () => {
    const small = { width: 120, height: 100 };
    const { x, y } = place(button, popup, small, { prefer: "below", align: "left", gap: 4 });
    expect([x, y]).toEqual([8, 8]);
  });
});
