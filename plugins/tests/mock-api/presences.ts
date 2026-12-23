import type { PresenceRecord, RawPresences } from "@sunrise/sdk";

/** Who is online in a test. `set` stands for something that Discord sent. */
export function createMockPresences(
  online: Map<string, PresenceRecord>,
  send: (handlerId: number, eventJson: string) => void,
) {
  const watchers = new Map<number, Set<string>>();
  const raw: RawPresences = {
    listPresences(userIdsJson) {
      const userIds: string[] = userIdsJson === undefined ? [...online.keys()] : JSON.parse(userIdsJson);
      return JSON.stringify(userIds.flatMap((id) => online.get(id) ?? []));
    },
    watchPresences: (handlerId) => void watchers.set(handlerId, new Set()),
    takeChangedPresences(handlerId) {
      const changed = [...(watchers.get(handlerId) ?? [])];
      watchers.get(handlerId)?.clear();
      return changed;
    },
    unwatchPresences: (handlerId) => void watchers.delete(handlerId),
  };
  return {
    raw,
    get watchers() {
      return watchers.size;
    },
    /** `null` for someone who went offline. */
    set(userId: string, presence: Partial<PresenceRecord> | null) {
      if (presence === null) online.delete(userId);
      else {
        const nothing = { desktop_status: null, mobile_status: null, web_status: null, embedded_status: null };
        online.set(userId, {
          user_id: userId,
          guild_id: null,
          status: "online",
          ...nothing,
          vr_status: null,
          activities: [],
          ...presence,
        });
      }
      for (const [handlerId, changed] of watchers) {
        const isWaiting = changed.size > 0;
        changed.add(userId);
        if (!isWaiting) send(handlerId, JSON.stringify("Click"));
      }
    },
  };
}
