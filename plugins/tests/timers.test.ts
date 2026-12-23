import { describe, expect, test } from "bun:test";
import { createSunriseClient } from "@sunrise/sdk";
import { createMockHost } from "./mock-host.ts";

describe("ctx.timers", () => {
  test("runs until it is stopped and keeps the shortest times of the core", () => {
    const host = createMockHost("timed");
    const { timers } = createSunriseClient("timed");
    const ran: string[] = [];
    const stop = timers.every(1, () => ran.push("every"));
    timers.after(0, () => ran.push("after"));
    const cancel = timers.after(100, () => ran.push("cancelled"));
    cancel();

    host.timers.advance(49);
    expect(ran).toEqual([]);
    host.timers.advance(500);
    expect(ran).toEqual(["after", "every", "every"]);
    stop();
    host.timers.advance(1000);
    expect(ran.length).toBe(3);
    expect(host.timers.running).toBe(0);
    host.cleanup();
  });
});
