import { describe, expect, test } from "bun:test";
import { createSunriseClient, type LoadedMessage } from "@sunrise/sdk";
import { createMockHost } from "./mock-host.ts";

const message = (id: string, content: string, more: Partial<LoadedMessage> = {}): LoadedMessage => ({
  id,
  channel_id: "200",
  guild_id: "300",
  author: { id: "99", username: "friend" },
  content,
  timestamp: "2026-12-20T01:00:00Z",
  edited_timestamp: null,
  type: 0,
  attachments: [],
  ...more,
});

describe("loaded messages", () => {
  test("plugins read what Discord has loaded and hear about more", () => {
    const host = createMockHost("history");
    const ctx = createSunriseClient();
    host.loaded.load([message("1", "one"), message("2", "two", { channel_id: "201" })]);
    expect(ctx.messages.loaded().map((m) => m.id)).toEqual(["1", "2"]);
    expect(ctx.messages.loaded("201").map((m) => m.content)).toEqual(["two"]);

    const heard: string[] = [];
    const stop = ctx.messages.onLoaded((page) => heard.push(...page.map((m) => m.id)));
    host.loaded.load([message("3", "three")]);
    stop();
    host.loaded.load([message("4", "four")]);
    expect(heard).toEqual(["3"]);
    expect(host.loaded.listening).toBe(0);
    host.cleanup();
  });
});
