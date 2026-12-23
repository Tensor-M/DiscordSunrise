import type { HandlerId, PresenceRecord, Snowflake, UiEvent } from "../types.ts";
import { allocateHandlerId } from "../ui.ts";

/** Presences change in bursts. One turn for each burst is enough. */
const COLLECT_MS = 100;

export interface PresencesClient {
  /** Everyone who is online, or those of `userIds` who are. */
  listPresences(userIds?: Snowflake[]): PresenceRecord[];
  /**
   * Runs `run` with the IDs of everyone who came online, left, or changed devices or activities.
   * The store is up to date by then: `getPresence` is `null` for someone who left.
   */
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
  onEvent(handlerId: HandlerId, handler: (event: UiEvent) => void): void;
  after(ms: number, run: () => void): void;
}

export function createPresences(host: PresencesHost): PresencesClient {
  return {
    listPresences: (userIds) => JSON.parse(host.raw().listPresences(userIds && JSON.stringify(userIds.map(String)))),
    onPresences(run) {
      const handlerId = allocateHandlerId();
      let isWatching = true;
      const take = () => {
        const userIds = isWatching ? host.raw().takeChangedPresences(handlerId) : [];
        if (userIds.length > 0) run(userIds);
      };
      host.onEvent(handlerId, () => host.after(COLLECT_MS, take));
      host.raw().watchPresences(handlerId);
      return () => {
        isWatching = false;
        host.raw().unwatchPresences(handlerId);
      };
    },
  };
}
