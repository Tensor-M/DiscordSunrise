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

test("messages.onSend disposer is idempotent and bound to its originating host", async () => {
  const host1 = createMockHost("outgoing-host-1");
  let offCallsHost1 = 0;
  const origOff1 = host1.raw.messages.offSend;
  host1.raw.messages.offSend = (id) => {
    offCallsHost1 += 1;
    origOff1(id);
  };

  const client = createSunriseClient();
  const off1 = client.messages.onSend((message) => ({ ...message, content: `${message.content} [1]` }));
  expect(host1.outgoing.listening).toBe(1);

  // Tear down host1 and replace it with host2 (whose first listener also gets numeric ID 1).
  host1.cleanup();
  const host2 = createMockHost("outgoing-host-2");
  try {
    const off2 = client.messages.onSend((message) => ({ ...message, content: `${message.content} [2]` }));
    expect(host2.outgoing.listening).toBe(1);

    // Calling off1 targets host1 only, is safe to call repeatedly, and never removes host2's listener.
    off1();
    off1();
    expect(offCallsHost1).toBe(1);
    expect(host1.outgoing.listening).toBe(0);
    expect(host2.outgoing.listening).toBe(1);
    expect(await host2.outgoing.send("hello")).toBe("hello [2]");

    off2();
    expect(host2.outgoing.listening).toBe(0);
  } finally {
    host2.cleanup();
  }
});
