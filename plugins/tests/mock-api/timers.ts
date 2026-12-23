import type { RawTimers } from "@sunrise/sdk";

/** Timers that run when a test calls `advance`. */
export function createMockTimers() {
  let now = 0;
  let nextId = 1;
  const timers = new Map<number, { at: number; every: number | null; run: () => void }>();
  const add = (ms: number, run: () => void, every: number | null) => {
    if (timers.size >= 32) throw new Error("invalid argument: a plugin can have 32 timers at a time");
    timers.set(nextId, { at: now + ms, every, run });
    return nextId++;
  };
  // The same limits as in js_host/timers.rs.
  const raw: RawTimers = {
    every: (ms, run) => add(Math.max(ms, 250), run, Math.max(ms, 250)),
    after: (ms, run) => add(Math.max(ms, 50), run, null),
    clear: (id) => void timers.delete(id),
  };
  return {
    raw,
    get running() {
      return timers.size;
    },
    advance(ms: number) {
      const end = now + ms;
      for (;;) {
        const due = [...timers].filter(([, timer]) => timer.at <= end).sort((a, b) => a[1].at - b[1].at)[0];
        if (!due) break;
        const [id, timer] = due;
        now = timer.at;
        if (timer.every === null) timers.delete(id);
        else timer.at += timer.every;
        timer.run();
      }
      now = end;
    },
  };
}
