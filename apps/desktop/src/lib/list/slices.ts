/** Doing long calculations in slices, so that the window keeps reacting. */

/** Milliseconds; leaves room for drawing at 60 frames per second. */
const SLICE = 6;

export class Slices {
  #end = performance.now() + SLICE;

  constructor(readonly signal?: AbortSignal) {}

  /** True if it is time to call `rest`. */
  get over(): boolean {
    return performance.now() > this.#end;
  }

  /** Lets the browser draw and handle input. Throws if the work was aborted. */
  async rest(): Promise<void> {
    await nextTask();
    this.signal?.throwIfAborted();
    this.#end = performance.now() + SLICE;
  }
}

// Messages arrive as soon as the browser is free, timeouts only after 4 ms.
const channel = new MessageChannel();
const waiting: (() => void)[] = [];
channel.port1.onmessage = () => waiting.shift()?.();

function nextTask(): Promise<void> {
  return new Promise((resolve) => {
    waiting.push(resolve);
    channel.port2.postMessage(null);
  });
}
