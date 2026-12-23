import type { RawAccount } from "@sunrise/sdk";

export function createMockAccount() {
  const raw: RawAccount = {};
  return { raw };
}
