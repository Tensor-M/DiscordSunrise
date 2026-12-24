import { parseJsonOrNull } from "../json.ts";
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
  onEvent(handlerId: HandlerId, handler: (event: UiEvent) => void): void;
  after(ms: number, run: () => void): void;
}

export function createPresences(host: PresencesHost): PresencesClient {
  return {
    listPresences: (userIds) =>
      parseJsonOrNull<PresenceRecord[]>(host.raw().listPresences(userIds && JSON.stringify(userIds.map(String)))) ?? [],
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
