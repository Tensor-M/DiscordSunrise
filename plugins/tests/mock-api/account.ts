import type { RawAccount } from "@sunrise/sdk";

export type AccountAction = { showActivity: boolean };

export function createMockAccount() {
  const actions: AccountAction[] = [];
  const raw: RawAccount = {
    setShowActivity: (on) => void actions.push({ showActivity: on }),
  };
  return { raw, actions };
}
