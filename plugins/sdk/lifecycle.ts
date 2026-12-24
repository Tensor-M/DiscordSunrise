export interface SubscriptionLifecycle {
  readonly active: boolean;
  guard<Args extends unknown[]>(run: (...args: Args) => void): (...args: Args) => void;
  guard<Args extends unknown[], Result>(
    run: (...args: Args) => Result,
    fallback: Result,
  ): (...args: Args) => Result;
  guardAsync<Args extends unknown[], Result>(
    run: (...args: Args) => Result | Promise<Result>,
    fallback: Result,
  ): (...args: Args) => Result | Promise<Result>;
  dispose(): void;
}

export function createLifecycle(teardown?: () => void): SubscriptionLifecycle {
  let active = true;

  function guard<Args extends unknown[]>(run: (...args: Args) => void): (...args: Args) => void;
  function guard<Args extends unknown[], Result>(
    run: (...args: Args) => Result,
    fallback: Result,
  ): (...args: Args) => Result;
  function guard<Args extends unknown[], Result>(
    run: (...args: Args) => Result,
    fallback?: Result,
  ): (...args: Args) => Result | undefined {
    return (...args) => {
      if (!active) return fallback;
      return run(...args);
    };
  }

  function guardAsync<Args extends unknown[], Result>(
    run: (...args: Args) => Result | Promise<Result>,
    fallback: Result,
  ): (...args: Args) => Result | Promise<Result> {
    return (...args) => {
      if (!active) return fallback;
      const result = run(...args);
      if (result instanceof Promise) {
        return result.then(
          (value) => (active ? value : fallback),
          (error) => {
            if (!active) return fallback;
            throw error;
          },
        );
      }
      return active ? result : fallback;
    };
  }

  function dispose(): void {
    if (!active) return;
    active = false;
    teardown?.();
  }

  return {
    get active() {
      return active;
    },
    guard,
    guardAsync,
    dispose,
  };
}
