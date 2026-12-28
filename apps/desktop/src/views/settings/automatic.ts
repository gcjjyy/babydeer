import type { Backend } from "$lib/api/types";

/** A verified package stays in the native window. A countdown belongs only to
 * the start screen that requested it, even if another screen opens and closes. */
export function automaticUpdate(
  backend: Pick<Backend, "checkUpdate">,
  idle: () => boolean,
  countdown: (version: string, seconds: number) => void,
  failed: () => void,
): { result: Promise<string | null>; cancel: () => void } {
  let active = true;
  let staged = false;
  let timer: ReturnType<typeof setInterval> | undefined;
  function cancel() {
    active = false;
    clearInterval(timer);
    if (staged) void backend.checkUpdate("discard").catch(() => {});
    staged = false;
  }
  async function start() {
    const version = await backend.checkUpdate("prepare");
    if (!version) return null;
    staged = true;
    if (!active || !idle()) {
      cancel();
      return version;
    }
    let seconds = 10;
    countdown(version, seconds);
    timer = setInterval(() => {
      if (!idle()) {
        cancel();
        countdown(version, 0);
      } else if (--seconds > 0) {
        countdown(version, seconds);
      } else {
        clearInterval(timer);
        staged = false;
        countdown(version, 0);
        void backend.checkUpdate("apply").catch(() => {
          if (active) {
            void backend.checkUpdate("discard").catch(() => {});
            failed();
          }
        });
      }
    }, 1000);
    return version;
  }
  return { result: start(), cancel };
}
