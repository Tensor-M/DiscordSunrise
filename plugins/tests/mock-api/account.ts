import type { RawAccount } from "@sunrise/sdk";

export type AccountAction =
  | { showActivity: boolean }
  | { markAllRead: { dms: boolean; mutedServers: boolean; handlerId: number } };

export function createMockAccount() {
  const actions: AccountAction[] = [];
  const raw: RawAccount = {
    setShowActivity: (on) => void actions.push({ showActivity: on }),
    markAllRead: (dms, mutedServers, handlerId) =>
      void actions.push({ markAllRead: { dms, mutedServers, handlerId } }),
  };
  return { raw, actions };
}
