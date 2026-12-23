import type { RawAccount } from "@sunrise/sdk";

export type AccountAction =
  | { showActivity: boolean }
  | { markAllRead: { dms: boolean; mutedServers: boolean; handlerId: number } };

export function createMockAccount() {
  let nextId = 1;
  let showsActivity: boolean | null = null;
  const actions: AccountAction[] = [];
  const listeners = new Map<number, (on: boolean | null) => void>();
  const raw: RawAccount = {
    getShowActivity: () => showsActivity,
    setShowActivity: (on) => void actions.push({ showActivity: on }),
    onShowActivityChange(listener) {
      listeners.set(nextId, listener);
      return nextId++;
    },
    offShowActivityChange: (id) => void listeners.delete(id),
    markAllRead: (dms, mutedServers, handlerId) =>
      void actions.push({ markAllRead: { dms, mutedServers, handlerId } }),
  };
  return {
    raw,
    actions,
    listeners,
    /** What Discord does when the setting changed, wherever that was. */
    changeShowActivity(on: boolean | null) {
      showsActivity = on;
      for (const listener of listeners.values()) listener(on);
    },
  };
}
