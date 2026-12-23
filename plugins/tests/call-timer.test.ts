import { afterEach, beforeEach, describe, expect, setSystemTime, test } from "bun:test";
import callTimer, { formatDuration, settings } from "../builtin/call-timer.ts";
import { createMockHost } from "./mock-host.ts";

const ME = "100000000000000001";
const JOINED = 1_800_000_000_000;

describe("CallTimer", () => {
  let host: ReturnType<typeof createMockHost>;

  /** What the core does when Discord says where the user is now. */
  const voiceState = (channelId: string | null, sinceMs = JOINED, userId = ME) => {
    host.emitGateway("VOICE_STATE_UPDATE", { user_id: userId, channel_id: channelId });
    if (userId === ME) {
      host.state.currentCall = channelId
        ? { channel_id: channelId, guild_id: null, since_ms: sinceMs }
        : null;
    }
    host.timers.advance(50);
  };
  const clock = () => {
    const rules = [...host.state.guiRules.values()];
    expect(rules.length).toBeLessThanOrEqual(1);
    if (!rules[0]) return null;
    expect(rules[0]).toMatchObject({ selector: "#rtc-voice-buttons", mode: "prepend" });
    return rules[0].payload[0].widget_type.Clock;
  };

  beforeEach(() => {
    setSystemTime(JOINED + 65_000);
    host = createMockHost("call-timer", callTimer.permissions);
    settings.reset();
  });
  afterEach(() => {
    callTimer.stop();
    host.cleanup();
    setSystemTime();
  });

  test("counts from the moment the user joined until they leave", () => {
    callTimer.start();
    expect(clock()).toBeNull();
    voiceState("700");
    expect(clock()).toMatchObject({ from_ms: 0, at_ms: JOINED, to_ms: null, rate: 1, running: true });
    voiceState(null);
    expect(clock()).toBeNull();
    expect(host.state.notices).toEqual([]);
  });

  test("starts again in another channel, but not when the user mutes", () => {
    callTimer.start();
    voiceState("700");
    const before = host.state.guiRules.get("call-timer:clock");
    voiceState("700");
    expect(host.state.guiRules.get("call-timer:clock")).toBe(before);
    voiceState("701", JOINED + 60_000);
    expect(clock()).toMatchObject({ at_ms: JOINED + 60_000 });
  });

  test("shows a call that was already going on, and nothing of other people", () => {
    host.state.currentCall = { channel_id: "700", guild_id: "5", since_ms: JOINED };
    callTimer.start();
    expect(clock()).toMatchObject({ at_ms: JOINED });
    voiceState(null, 0, "2");
    expect(host.timers.running).toBe(0);
    expect(clock()).toMatchObject({ at_ms: JOINED });
  });

  test("does not miss a call that the store learns about late", () => {
    callTimer.start();
    host.emitGateway("VOICE_STATE_UPDATE", { user_id: ME, channel_id: "700" });
    host.timers.advance(500);
    expect(clock()).toBeNull();
    host.state.currentCall = { channel_id: "700", guild_id: null, since_ms: JOINED };
    host.timers.advance(500);
    expect(clock()).toMatchObject({ at_ms: JOINED });
  });

  test("tells the time after a call only if the user wants that", () => {
    settings.set("notifyOnLeave", true);
    callTimer.start();
    voiceState("700");
    voiceState("701", JOINED + 5_000);
    expect(host.state.notices).toEqual([]);
    voiceState(null);
    expect(host.state.notices.map((notice) => notice.message)).toEqual(["You were in the call for 1:00"]);
  });

  test("/calltimer answers with the time", () => {
    callTimer.start();
    expect(host.runCommand("calltimer", {}).reply_text).toBe("You are not in a call.");
    voiceState("700");
    expect(host.runCommand("calltimer", {}).reply_text).toBe("You have been in the call for 1:05.");
  });

  test("takes the clock away when it is turned off", () => {
    callTimer.start();
    voiceState("700");
    callTimer.stop();
    expect(clock()).toBeNull();
  });

  test("writes times like Discord", () => {
    const written = [-1, 0, 59_999, 754_000, 3_600_000, 3_725_000].map(formatDuration);
    expect(written).toEqual(["0:00", "0:00", "0:59", "12:34", "1:00:00", "1:02:05"]);
  });
});
