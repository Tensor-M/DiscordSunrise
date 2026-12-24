import { afterEach, describe, expect, test } from "bun:test";
import type { FetchResponse } from "@sunrise/sdk";
import callTimer, { settings as callTimerSettings } from "../builtin/call-timer.ts";
import readAll, { settings as readAllSettings } from "../builtin/read-all-notifications.ts";
import silentTyping, { settings as silentTypingSettings } from "../builtin/silent-typing.ts";
import translate, { settings as translateSettings } from "../builtin/translate.ts";
import volumeBooster, { settings as volumeBoosterSettings } from "../builtin/volume-booster.ts";
import { verifyPluginLifecycle, type MockHost } from "./lifecycle-helper.ts";
import { createMockHost } from "./mock-host.ts";

const ME = "100000000000000001";
const FRIEND = "100000000000000002";

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

describe("Built-in plugin teardown lifecycle", () => {
  let activeHost: MockHost | null = null;

  const track = (host: MockHost) => {
    activeHost = host;
    return host;
  };

  afterEach(() => {
    activeHost?.cleanup();
    activeHost = null;
    callTimerSettings.reset();
    readAllSettings.reset();
    silentTypingSettings.reset();
    translateSettings.reset();
    volumeBoosterSettings.reset();
  });

  test("translate: stopping before 500ms SETTLE leaves zero timers and does not mount chatbar button", async () => {
    const host = track(createMockHost("translate", translate.permissions));
    translate.start();
    expect(host.timers.running).toBeGreaterThan(0);

    await verifyPluginLifecycle({
      plugin: translate,
      host,
      advanceTimersMs: 1_000,
      settingChanges: [
        ["button", true],
        ["language", "fr"],
      ],
    });
  });

  test("translate: stopping during 60s SHORT_BREAK and pending /translate leaves zero timers and zero late notices", async () => {
    const host = track(createMockHost("translate", translate.permissions));
    host.state.currentUserId = ME;
    host.state.messages.set("300000000000000001", {
      id: "300000000000000001",
      channel_id: "200",
      guild_id: "300",
      author_id: FRIEND,
      content: "hallo welt",
      timestamp: "2026-12-20T00:00:00Z",
      edited_timestamp: null,
      message_type: 0,
      referenced_message_id: null,
      attachments_json: "[]",
      embeds_json: "[]",
      deleted: false,
      received_at_ms: 1,
    });

    // Trigger SHORT_BREAK via failing auto-translation
    host.state.fetchResponder = () => ({ status: 429, headers: {}, body: "{}" });
    translate.start();
    translate.onSettingChange?.("auto", true);
    host.timers.advance(500);
    host.decorate.show("message-content-300000000000000001");
    await Bun.sleep(2);
    expect(host.timers.running).toBe(1);

    // Trigger pending /translate command (resolve case) and another (reject case)
    const pendingOk = deferred<FetchResponse>();
    const pendingErr = deferred<FetchResponse>();
    let call = 0;
    host.state.fetchResponder = () => (++call === 1 ? pendingOk.promise : pendingErr.promise);
    host.runCommand("translate", { text: "bonjour" });
    host.runCommand("translate", { text: "salut" });

    await verifyPluginLifecycle({
      plugin: translate,
      host,
      advanceTimersMs: 65_000,
      afterStop: async () => {
        pendingOk.resolve({
          status: 200,
          headers: {},
          body: JSON.stringify({ sentences: [{ trans: "hello" }], src: "fr" }),
        });
        pendingErr.reject(new Error("network down"));
        await Bun.sleep(2);
      },
    });
  });

  test("translate: stopping while auto-translation fetch is in flight and fails skips break timer and notice", async () => {
    const host = track(createMockHost("translate", translate.permissions));
    host.state.currentUserId = ME;
    host.state.messages.set("300000000000000002", {
      id: "300000000000000002",
      channel_id: "200",
      guild_id: "300",
      author_id: FRIEND,
      content: "guten tag",
      timestamp: "2026-12-20T00:00:00Z",
      edited_timestamp: null,
      message_type: 0,
      referenced_message_id: null,
      attachments_json: "[]",
      embeds_json: "[]",
      deleted: false,
      received_at_ms: 1,
    });

    const pendingAuto = deferred<FetchResponse>();
    host.state.fetchResponder = () => pendingAuto.promise;
    translate.start();
    translate.onSettingChange?.("auto", true);
    host.timers.advance(500);
    host.decorate.show("message-content-300000000000000002");

    await verifyPluginLifecycle({
      plugin: translate,
      host,
      advanceTimersMs: 65_000,
      afterStop: async () => {
        pendingAuto.reject(new Error("upstream failure"));
        await Bun.sleep(2);
      },
    });
  });

  test("call-timer: stopping immediately after VOICE_STATE_UPDATE cancels 50ms and 1000ms timers", async () => {
    const host = track(createMockHost("call-timer", callTimer.permissions));
    host.state.currentUserId = ME;
    callTimer.start();

    host.state.currentCall = { channel_id: "700", guild_id: null, since_ms: Date.now() };
    host.emitGateway("VOICE_STATE_UPDATE", { user_id: ME, channel_id: "700" });
    expect(host.timers.running).toBe(2);

    await verifyPluginLifecycle({
      plugin: callTimer,
      host,
      advanceTimersMs: 2_000,
    });
  });

  test("read-all-notifications: stopping before markAllRead resolves suppresses both success and failure notices", async () => {
    const host = track(createMockHost("read-all-notifications", readAll.permissions));
    readAll.start();

    const triggerMarkAll = () => {
      const btn = host.titleBar.buttons.get("read-all")!;
      host.fireUiEvent(btn.handler_id, "Click");
      host.timers.advance(400);
      host.fireUiEvent(btn.handler_id, "Click");
    };

    triggerMarkAll();
    triggerMarkAll();
    const pending = host.account.actions.flatMap((action) => ("markAllRead" in action ? [action.markAllRead] : []));
    expect(pending).toHaveLength(2);

    await verifyPluginLifecycle({
      plugin: readAll,
      host,
      advanceTimersMs: 5_000,
      afterStop: () => {
        host.fireUiEvent(pending[0]!.handlerId, { Input: '{"servers":3,"dms":1}' });
        host.fireUiEvent(pending[1]!.handlerId, { Input: "null" });
      },
    });
  });

  test("silent-typing: onSettingChange after stop() persists settings without mutating endpoint rules or chatbar button", async () => {
    const host = track(createMockHost("silent-typing", silentTyping.permissions));
    silentTyping.start();

    await verifyPluginLifecycle({
      plugin: silentTyping,
      host,
      settingChanges: [
        ["enabled", false],
        ["showChatbarButton", false],
        ["buttonAnchor", "right-of-emoji"],
      ],
    });

    expect(silentTypingSettings.store.enabled).toBe(false);
    expect(silentTypingSettings.store.showChatbarButton).toBe(false);
    expect(silentTypingSettings.store.buttonAnchor).toBe("right-of-emoji");

    // Restarting picks up the persisted setting values
    silentTyping.start();
    expect(host.state.endpointRules.get("silent-typing:drop-typing")?.action).toBe("pass");
    expect(host.state.chatbarButtons.size).toBe(0);
    silentTyping.stop();
  });

  test("volume-booster: onSettingChange after stop() persists max without raising voice limit", async () => {
    const host = track(createMockHost("volume-booster", volumeBooster.permissions));
    volumeBooster.start();

    await verifyPluginLifecycle({
      plugin: volumeBooster,
      host,
      settingChanges: [["max", 400]],
    });

    expect(volumeBoosterSettings.store.max).toBe(400);

    // Restarting applies the updated max limit
    volumeBooster.start();
    expect(host.voice.limit?.max).toBe(400);
    volumeBooster.stop();
  });
});
