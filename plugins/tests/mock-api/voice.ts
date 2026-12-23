import type { RawVoice } from "@sunrise/sdk";

export function createMockVoice() {
  const raw: RawVoice = {};
  return { raw };
}
