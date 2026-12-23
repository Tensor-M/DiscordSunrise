import { describe, expect, test } from "bun:test";
import { createSunriseClient, setSunriseHost } from "@sunrise/sdk";
import { createMockHost } from "./mock-host.ts";

describe("what the core does not know", () => {
  test("is null, although the core answers with undefined", () => {
    const { raw, cleanup } = createMockHost("curious");
    const nothing = () => undefined as never;
    const store = Object.fromEntries(Object.keys(raw.store).map((name) => [name, nothing]));
    setSunriseHost({
      ...raw,
      store: store as unknown as typeof raw.store,
      secrets: { ...raw.secrets, get: nothing },
      storage: { ...raw.storage, get: nothing },
    });
    const ctx = createSunriseClient("curious");
    const { store: read } = ctx;
    for (const value of [
      read.currentUserId(),
      read.currentCall(),
      read.getUser("1"),
      read.getGuild("1"),
      read.getChannel("1"),
      read.getMember("1", "1"),
      read.getMessage("1"),
      read.getVoiceState("1"),
      read.getPresence("1"),
      read.getReadState("1"),
      read.stats(),
      ctx.secrets.get("a"),
      ctx.storage.get("a"),
    ]) {
      expect(value).toBeNull();
    }
    expect([read.getRelationships(), read.getMessageEdits("1"), read.getTyping("1")]).toEqual([[], [], []]);
    cleanup();
  });
});
