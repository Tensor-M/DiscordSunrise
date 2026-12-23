export interface TimersClient {
  /**
   * Runs `run` every `ms` milliseconds, at least 250, until the returned function is called or the
   * plugin stops. Turns that were missed are left out. To show a time that counts, draw
   * `ui.clock`: it needs no timer.
   */
  every(ms: number, run: () => void): () => void;
  /** Runs `run` once after `ms` milliseconds, at least 50. */
  after(ms: number, run: () => void): () => void;
}

export interface RawTimers {
  every(ms: number, run: () => void): number;
  after(ms: number, run: () => void): number;
  clear(id: number): void;
}

export function createTimers(raw: () => RawTimers): TimersClient {
  const start = (kind: "every" | "after", ms: number, run: () => void) => {
    const id = raw()[kind](ms, run);
    return () => raw().clear(id);
  };
  return {
    every: (ms, run) => start("every", ms, run),
    after: (ms, run) => start("after", ms, run),
  };
}
