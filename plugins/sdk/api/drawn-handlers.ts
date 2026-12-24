import type { HandlerId } from "../types.ts";

const KEPT_AFTER_USE = 2000;
const CLEANED_PER_NEW_ONE = 3;

export interface Drawings {
  set(name: string, ids: Iterable<HandlerId | null>): void;
  drop(name: string): void;
  dropAll(): void;
  dropOldest(most: number): string[];
}

export interface DrawnHandlers {
  bound(id: HandlerId): void;
  called(id: HandlerId): void;
  drawings(): Drawings;
}

const UNTRACKED: Drawings = { set() {}, drop() {}, dropAll() {}, dropOldest: () => [] };

export function createDrawnHandlers(forget?: (id: HandlerId) => void): DrawnHandlers {
  if (!forget) return { bound() {}, called() {}, drawings: () => UNTRACKED };

  const uses = new Map<HandlerId, number>();
  const undrawn = new Set<HandlerId>();
  const unused = new Set<HandlerId>();
  const gone: HandlerId[][] = [];
  const isOwn = (id: HandlerId | null): id is HandlerId =>
    id !== null && (undrawn.has(id) || uses.has(id) || unused.has(id));

  const release = (ids: HandlerId[]) => {
    for (const id of ids) {
      const left = uses.get(id)! - 1;
      if (left > 0) {
        uses.set(id, left);
      } else {
        uses.delete(id);
        if (!undrawn.has(id)) unused.add(id);
      }
    }
  };

  const cleanUp = () => {
    for (let count = 0; count < CLEANED_PER_NEW_ONE && gone.length > 0; count++) release(gone.pop()!);
    let most = CLEANED_PER_NEW_ONE;
    for (const id of unused) {
      if (unused.size <= KEPT_AFTER_USE || most-- === 0) return;
      unused.delete(id);
      forget(id);
    }
  };

  const drawings = (): Drawings => {
    const drawn = new Map<string, HandlerId[]>();
    const set = (name: string, ids: Iterable<HandlerId | null>) => {
      const next = [...ids].filter(isOwn);
      const previous = drawn.get(name);
      for (const id of next) {
        uses.set(id, (uses.get(id) ?? 0) + 1);
        undrawn.delete(id);
        unused.delete(id);
      }
      drawn.delete(name);
      if (next.length > 0) drawn.set(name, next);
      if (previous) release(previous);
    };
    return {
      set,
      drop: (name) => set(name, []),
      dropAll() {
        for (const ids of drawn.values()) gone.push(ids);
        drawn.clear();
      },
      dropOldest(most) {
        const dropped: string[] = [];
        for (const name of drawn.keys()) {
          if (drawn.size <= most) break;
          set(name, []);
          dropped.push(name);
        }
        return dropped;
      },
    };
  };

  return {
    bound(id) {
      unused.delete(id);
      undrawn.add(id);
      cleanUp();
    },
    called(id) {
      if (unused.delete(id)) unused.add(id);
    },
    drawings,
  };
}
