export interface TimersClient {
  /** Runs `run` every `ms` milliseconds until the returned function is called or the plugin stops. */
  every(ms: number, run: () => void): () => void;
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
