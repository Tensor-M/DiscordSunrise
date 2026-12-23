import { expect, test } from "bun:test";
import { createSunriseClient } from "@sunrise/sdk";
import { createMockHost } from "./mock-host.ts";

test("messages.onSend changes, stops, or leaves the user's messages", async () => {
  const host = createMockHost("outgoing");
  const { messages } = createSunriseClient();
  const seen: unknown[] = [];
  const off = messages.onSend((message) => {
    seen.push(message);
    if (message.content === "stop") return null;
    if (message.content === "leave") return;
    return { ...message, content: message.content.toUpperCase() };
  });
  expect(await host.outgoing.send("hi", { editedId: "300" })).toBe("HI");
  expect(seen).toEqual([{ content: "hi", channelId: "200", guildId: null, editedId: "300" }]);
  expect(await host.outgoing.send("leave")).toBe("leave");
  expect(await host.outgoing.send("stop")).toBeNull();

  const offSlow = messages.onSend(async (message) => {
    await Bun.sleep(1);
    if (message.content === "FAIL") throw new Error("no");
    return { ...message, content: `${message.content}!` };
  });
  expect(await host.outgoing.send("hi")).toBe("HI!");
  expect(await host.outgoing.send("fail")).toBeNull();
  off();
  expect(await host.outgoing.send("hi")).toBe("hi!");
  offSlow();
  expect(host.outgoing.listening).toBe(0);
  host.cleanup();
});
