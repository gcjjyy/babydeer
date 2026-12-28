import { afterEach, expect, test, vi } from "vitest";
import { automaticUpdate } from "./automatic";

afterEach(() => {
  vi.useRealTimers();
});

test("the native staged package is applied only after ten idle seconds", async () => {
  vi.useFakeTimers();
  const checkUpdate = vi.fn(async () => "9.0");
  const countdown = vi.fn();
  const update = automaticUpdate({ checkUpdate }, () => true, countdown, vi.fn());
  await update.result;
  expect(countdown).toHaveBeenCalledWith("9.0", 10);
  await vi.advanceTimersByTimeAsync(9999);
  expect(checkUpdate.mock.calls).toEqual([["prepare"]]);
  await vi.advanceTimersByTimeAsync(1);
  expect(checkUpdate.mock.calls).toEqual([["prepare"], ["apply"]]);
});

test.each(["leave", "busy", "cancel"])("discard before restarting on %s", async (cause) => {
  vi.useFakeTimers();
  let idle = true;
  const checkUpdate = vi.fn(async () => "9.0");
  const update = automaticUpdate({ checkUpdate }, () => idle, vi.fn(), vi.fn());
  if (cause === "leave") update.cancel();
  await update.result;
  if (cause === "busy") idle = false;
  if (cause === "cancel") update.cancel();
  await vi.advanceTimersByTimeAsync(20000);
  expect(checkUpdate.mock.calls).toEqual([["prepare"], ["discard"]]);
});

test("an unsigned or unavailable download cannot start a countdown", async () => {
  const checkUpdate = vi.fn().mockRejectedValue(new Error());
  const countdown = vi.fn();
  const update = automaticUpdate({ checkUpdate }, () => true, countdown, vi.fn());
  await expect(update.result).rejects.toThrow();
  expect(countdown).not.toHaveBeenCalled();
});

test("an installation failure releases the package and reports the error once", async () => {
  vi.useFakeTimers();
  const checkUpdate = vi.fn(async (mode: string) => {
    if (mode === "apply") throw new Error("busy");
    return "9.0";
  });
  const failed = vi.fn();
  const update = automaticUpdate({ checkUpdate }, () => true, vi.fn(), failed);
  await update.result;
  await vi.advanceTimersByTimeAsync(20000);
  update.cancel();
  expect(checkUpdate.mock.calls).toEqual([["prepare"], ["apply"], ["discard"]]);
  expect(failed).toHaveBeenCalledOnce();
});
