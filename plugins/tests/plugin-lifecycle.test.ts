import { afterEach, describe, expect, test } from "bun:test";
import type { FetchResponse, MediaState, UiNode } from "@sunrise/sdk";
import callTimer, { settings as callTimerSettings } from "../builtin/call-timer.ts";
import gameActivity from "../builtin/game-activity.ts";
import readAll, { settings as readAllSettings } from "../builtin/read-all-notifications.ts";
import silentTyping, { settings as silentTypingSettings } from "../builtin/silent-typing.ts";
import spotifyControls, { settings as spotifyControlsSettings } from "../builtin/spotify-controls.ts";
import translate, { settings as translateSettings } from "../builtin/translate.ts";
import volumeBooster, { settings as volumeBoosterSettings } from "../builtin/volume-booster.ts";
import { verifyPluginLifecycle, type MockHost } from "./lifecycle-helper.ts";
import { createMockHost } from "./mock-host.ts";

const ME = "100000000000000001";
const FRIEND = "100000000000000002";

const SAMPLE_SONG: MediaState = {
  title: "Test Song",
  artist: "Test Artist",
  album: "Test Album",
  cover: "sunrise/pictures/test.png",
  playing: true,
  position_ms: 10_000,
  at_ms: 1_000,
  duration_ms: 180_000,
  rate: 1,
  can: { play: true, next: true, previous: true, seek: true },
  shuffle: false,
  repeat: "off",
  volume: 0.8,
};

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
    spotifyControlsSettings.reset();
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

  test("spotify-controls: repeated start/stop unbinds all 9 slot handlers and stale events dispatch zero commands", async () => {
    const host = track(createMockHost("spotify-controls", spotifyControls.permissions));
    host.media.report(SAMPLE_SONG);

    let staleHandlers: ((eventJson: string) => void)[] = [];
    for (let cycle = 0; cycle < 3; cycle++) {
      spotifyControls.start();
      const entries = [...host.state.uiHandlers.entries()];
      expect(entries).toHaveLength(9);
      staleHandlers = entries.map(([, fn]) => fn);
      spotifyControls.stop();
      expect(host.state.uiHandlers.size).toBe(0);
    }

    for (const fn of staleHandlers) {
      fn(JSON.stringify("Click"));
      fn(JSON.stringify({ Slider: 50 }));
    }
    expect(host.media.commands).toEqual([]);

    // Older host without slots.offEvent: retained handlers still ignore post-stop events
    const { offEvent: _omitted, ...legacySlots } = host.raw.slots;
    host.raw.slots = legacySlots as typeof host.raw.slots;
    spotifyControls.start();
    const retainedIds = [...host.state.uiHandlers.keys()];
    expect(retainedIds).toHaveLength(9);
    await verifyPluginLifecycle({
      plugin: spotifyControls,
      host,
      afterStop: () => {
        for (const id of retainedIds) {
          host.fireUiEvent(id, "Click");
          host.fireUiEvent(id, { Slider: 50 });
        }
      },
    });
    expect(host.media.commands).toEqual([]);
  });

  test("translate: post-stop retained UI clicks do not resurrect outgoing hook, chatbar button, storage, or fetches", async () => {
    const host = track(createMockHost("translate", translate.permissions));
    host.state.currentUserId = ME;
    const msgId = "300000000000000010";
    host.state.messages.set(msgId, {
      id: msgId,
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
    host.state.fetchResponder = () => ({ status: 429, headers: {}, body: "{}" });

    translate.start();
    host.timers.advance(500);

    const chatbarHandlerId = host.state.chatbarButtons.get("translate-writing").handler_id as number;
    const barNodes = host.decorate.show(`msg-bar-${msgId}`).flat();
    const barHandlerId = barNodes.find((n) => n.on_click != null)!.on_click!;

    // Trigger a failed translation so both "Try again" and "Hide" links are drawn
    host.decorate.show(`message-content-${msgId}`);
    host.fireUiEvent(barHandlerId, "Click");
    await Bun.sleep(2);
    const contentNodes = host.decorate.show(`message-content-${msgId}`).flat();
    const contentHandlerIds = contentNodes.flatMap((n) => (n.on_click != null ? [n.on_click] : []));
    expect(contentHandlerIds.length).toBeGreaterThanOrEqual(2);

    host.state.storage.clear();

    await verifyPluginLifecycle({
      plugin: translate,
      host,
      afterStop: () => {
        host.fireUiEvent(chatbarHandlerId, "Click");
        host.fireUiEvent(barHandlerId, "Click");
        for (const id of contentHandlerIds) {
          host.fireUiEvent(id, "Click");
        }
      },
    });
    expect(host.state.storage.size).toBe(0);
  });

  test("translate: stopping while translateOwn awaits a fetch leaves outgoing message untouched on resolve and reject", async () => {
    for (const outcome of ["resolve", "reject"] as const) {
      const host = track(createMockHost("translate", translate.permissions));
      host.state.currentUserId = ME;
      const pending = deferred<FetchResponse>();
      host.state.fetchResponder = () => pending.promise;

      translate.start();
      host.timers.advance(500);
      const chatbarHandlerId = host.state.chatbarButtons.get("translate-writing").handler_id as number;
      host.fireUiEvent(chatbarHandlerId, "Click");
      expect(host.outgoing.listening).toBe(1);

      const sending = host.outgoing.send("hello world");
      await Bun.sleep(2);
      expect(host.state.fetchCalls).toHaveLength(1);

      translate.stop();

      if (outcome === "resolve") {
        pending.resolve({
          status: 200,
          headers: {},
          body: JSON.stringify({ sentences: [{ trans: "hola mundo" }], src: "en" }),
        });
      } else {
        pending.reject(new Error("network failure"));
      }

      const result = await sending;
      expect(result).toBe("hello world");
      expect(host.timers.running).toBe(0);
      host.cleanup();
      translateSettings.reset();
    }
  });

  test("translate: switching place from menu to bar at 100ms tears down showMenuTranslate at 500ms SETTLE", () => {
    const host = track(createMockHost("translate", translate.permissions));
    translateSettings.set("place", "menu");
    translate.start();
    expect(host.decorate.isMenuTranslateShown).toBe(true);

    host.timers.advance(100);
    translate.onSettingChange?.("place", "bar");
    host.timers.advance(400);

    expect(host.decorate.isMenuTranslateShown).toBe(false);
    translate.stop();
  });

  test("game-activity: post-stop retained click does nothing and setShowActivity throw is caught without orphan timer", async () => {
    const host = track(createMockHost("game-activity", gameActivity.permissions));
    gameActivity.start();
    host.account.changeShowActivity(true);

    const getClickId = () => {
      const nodes = host.state.guiRules.get("game-activity-toggle")!.payload as UiNode[];
      return nodes.find((node) => node.on_click != null)!.on_click!;
    };

    // Host IPC error from setShowActivity must be caught without throwing or scheduling a 5000ms timer
    const originalSet = host.raw.account!.setShowActivity;
    host.raw.account!.setShowActivity = () => {
      throw new Error("host IPC failed");
    };
    expect(() => host.fireUiEvent(getClickId(), "Click")).not.toThrow();
    expect(host.timers.running).toBe(0);
    host.timers.advance(6_000);
    expect(host.state.notices).toEqual([]);
    host.raw.account!.setShowActivity = originalSet;

    // Retained click after stop() makes zero setShowActivity calls and schedules zero timers
    const retainedClickId = getClickId();
    await verifyPluginLifecycle({
      plugin: gameActivity,
      host,
      advanceTimersMs: 6_000,
      afterStop: () => {
        host.fireUiEvent(retainedClickId, "Click");
        host.timers.advance(6_000);
      },
    });
    expect(host.account.actions).toEqual([]);
  });

  test("silent-typing: post-stop retained chatbar click adds zero endpoint rules, buttons, or notices", async () => {
    const host = track(createMockHost("silent-typing", silentTyping.permissions));
    silentTyping.start();
    const retainedClickId = host.state.chatbarButtons.get("silent-typing-toggle").handler_id as number;

    await verifyPluginLifecycle({
      plugin: silentTyping,
      host,
      afterStop: () => {
        host.fireUiEvent(retainedClickId, "Click");
      },
    });
  });
});
