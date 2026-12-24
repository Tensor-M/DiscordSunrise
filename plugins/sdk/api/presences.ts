import { parseJsonOrNull } from "../json.ts";
import { createLifecycle } from "../lifecycle.ts";
import type { HandlerId, PresenceRecord, Snowflake, UiEvent } from "../types.ts";
import { allocateHandlerId } from "../ui.ts";

const COLLECT_MS = 100;

export interface PresencesClient {
  listPresences(userIds?: Snowflake[]): PresenceRecord[];
  onPresences(run: (userIds: Snowflake[]) => void): () => void;
}

export interface RawPresences {
  listPresences(userIdsJson?: string): string;
  watchPresences(handlerId: HandlerId): void;
  takeChangedPresences(handlerId: HandlerId): string[];
  unwatchPresences(handlerId: HandlerId): void;
}

interface PresencesHost {
  raw(): RawPresences;
  onEvent(handlerId: HandlerId, handler: (event: UiEvent) => void): (() => void) | void;
  after(ms: number, run: () => void): () => void;
}

export function createPresences(host: PresencesHost): PresencesClient {
  return {
    listPresences: (userIds) =>
      parseJsonOrNull<PresenceRecord[]>(host.raw().listPresences(userIds && JSON.stringify(userIds.map(String)))) ?? [],
    onPresences(run) {
      const handlerId = allocateHandlerId();
      let cancelTimer: (() => void) | null = null;
      let offEvent: (() => void) | void;
      const life = createLifecycle(() => {
        cancelTimer?.();
        cancelTimer = null;
        offEvent?.();
        host.raw().unwatchPresences(handlerId);
      });
      const take = life.guard(() => {
        cancelTimer = null;
        const userIds = host.raw().takeChangedPresences(handlerId);
        if (userIds.length > 0 && life.active) run(userIds);
      });
      offEvent = host.onEvent(
        handlerId,
        life.guard(() => {
          if (cancelTimer !== null) return;
          cancelTimer = host.after(COLLECT_MS, take);
        }),
      );
      try {
        host.raw().watchPresences(handlerId);
      } catch (error) {
        offEvent?.();
        throw error;
      }
      return life.dispose;
    },
  };
}
