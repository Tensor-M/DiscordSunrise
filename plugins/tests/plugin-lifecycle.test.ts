import { afterEach, describe, expect, test } from "bun:test";
import type { FetchResponse, MediaState } from "@sunrise/sdk";
import callTimer, { settings as callTimerSettings } from "../builtin/call-timer.ts";
import emojiCloner from "../builtin/emoji-cloner.ts";
import gameActivity from "../builtin/game-activity.ts";
import messageLogger, { settings as messageLoggerSettings } from "../builtin/message-logger.ts";
import noTrack, { settings as noTrackSettings } from "../builtin/no-track.ts";
import platformIndicators, { settings as platformIndicatorsSettings } from "../builtin/platform-indicators.ts";
import quickDelete, { settings as quickDeleteSettings } from "../builtin/quick-delete.ts";
import quickReply, { settings as quickReplySettings } from "../builtin/quick-reply.ts";
import readAll, { settings as readAllSettings } from "../builtin/read-all-notifications.ts";
import silentTyping, { settings as silentTypingSettings } from "../builtin/silent-typing.ts";
import spotifyControls, { settings as spotifyControlsSettings } from "../builtin/spotify-controls.ts";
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
    messageLoggerSettings.reset();
    noTrackSettings.reset();
    platformIndicatorsSettings.reset();
    quickDeleteSettings.reset();
    quickReplySettings.reset();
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

  test("translate: stopping cancels queued limiter fetches so settling in-flight work dispatches zero post-stop requests", async () => {
    const host = track(createMockHost("translate", translate.permissions));
    const inFlight: ReturnType<typeof deferred<FetchResponse>>[] = [];
    host.state.fetchResponder = () => {
      const next = deferred<FetchResponse>();
      inFlight.push(next);
      return next.promise;
    };

    translate.start();
    // Fill all 7 MAX_TOTAL_FETCHES slots and queue 3 more interactive requests.
    for (let i = 0; i < 10; i++) {
      host.runCommand("translate", { text: `queued-stop-${i}` });
    }
    expect(host.state.fetchCalls).toHaveLength(7);
    expect(inFlight).toHaveLength(7);

    await verifyPluginLifecycle({
      plugin: translate,
      host,
      afterStop: async () => {
        for (const pending of inFlight) {
          pending.resolve({
            status: 200,
            headers: {},
            body: JSON.stringify({ sentences: [{ trans: "ok" }], src: "de" }),
          });
        }
        await Bun.sleep(5);
      },
    });
  });

  test("translate: stop() to start() remount drops stale mount-1 queued work while preserving in-flight slot accounting", async () => {
    const host = track(createMockHost("translate", translate.permissions));
    const inFlight: ReturnType<typeof deferred<FetchResponse>>[] = [];
    const requestedBodies: string[] = [];
    host.state.fetchResponder = (_url, options) => {
      requestedBodies.push(String(options?.body ?? ""));
      const next = deferred<FetchResponse>();
      inFlight.push(next);
      return next.promise;
    };

    // Mount 1 fills all 7 in-flight slots + 3 stale queued entries.
    translate.start();
    for (let i = 0; i < 10; i++) {
      host.runCommand("translate", { text: `mount1-stale-${i}` });
    }
    expect(host.state.fetchCalls).toHaveLength(7);

    // Stop mount 1 and immediately remount mount 2 while mount 1's 7 host fetches are still open.
    translate.stop();
    translate.start();

    host.runCommand("translate", { text: "mount2-fresh-0" });
    // Slot accounting from mount 1 is preserved, so mount 2 waits instead of exceeding MAX_TOTAL_FETCHES (7).
    expect(host.state.fetchCalls).toHaveLength(7);

    // Settling one mount-1 in-flight fetch immediately dispatches mount 2's request without running stale mount-1 entries.
    inFlight[0]!.resolve({
      status: 200,
      headers: {},
      body: JSON.stringify({ sentences: [{ trans: "done-0" }], src: "de" }),
    });
    await Bun.sleep(5);

    expect(host.state.fetchCalls).toHaveLength(8);
    expect(requestedBodies[7]).toContain("mount2-fresh-0");
    expect(requestedBodies.some((body) => body.includes("mount1-stale-7"))).toBe(false);
    expect(requestedBodies.some((body) => body.includes("mount1-stale-8"))).toBe(false);
    expect(requestedBodies.some((body) => body.includes("mount1-stale-9"))).toBe(false);

    await verifyPluginLifecycle({
      plugin: translate,
      host,
      afterStop: async () => {
        for (const pending of inFlight.slice(1)) {
          pending.resolve({
            status: 200,
            headers: {},
            body: JSON.stringify({ sentences: [{ trans: "done" }], src: "de" }),
          });
        }
        await Bun.sleep(5);
      },
    });
  });

  test("translate: stopping while a placeholder translation is in flight suppresses recoverPieces() fetches", async () => {
    const host = track(createMockHost("translate", translate.permissions));
    const pendingInitial = deferred<FetchResponse>();
    host.state.fetchResponder = () => pendingInitial.promise;

    translate.start();
    host.runCommand("translate", { text: "bonjour https://example.com monde" });
    expect(host.state.fetchCalls).toHaveLength(1);

    await verifyPluginLifecycle({
      plugin: translate,
      host,
      afterStop: async () => {
        // Resolve with corrupted/missing ⟦0⟧ placeholder, which would normally trigger recoverPieces().
        pendingInitial.resolve({
          status: 200,
          headers: {},
          body: JSON.stringify({ sentences: [{ trans: "hello example world" }], src: "fr" }),
        });
        await Bun.sleep(5);
      },
    });
  });

  test("translate: switching language or service mid-batch suppresses stale recoverPieces() fetches", async () => {
    const host = track(createMockHost("translate", translate.permissions));
    host.state.currentUserId = ME;
    host.state.messages.set("300000000000000050", {
      id: "300000000000000050",
      channel_id: "200",
      guild_id: "300",
      author_id: FRIEND,
      content: "probe message",
      timestamp: "2026-12-20T00:00:00Z",
      edited_timestamp: null,
      message_type: 0,
      referenced_message_id: null,
      attachments_json: "[]",
      embeds_json: "[]",
      deleted: false,
      received_at_ms: 1,
    });
    host.state.messages.set("300000000000000051", {
      id: "300000000000000051",
      channel_id: "200",
      guild_id: "300",
      author_id: FRIEND,
      content: "hola https://example.com mundo",
      timestamp: "2026-12-20T00:00:00Z",
      edited_timestamp: null,
      message_type: 0,
      referenced_message_id: null,
      attachments_json: "[]",
      embeds_json: "[]",
      deleted: false,
      received_at_ms: 2,
    });

    translateSettings.store.service = "google-cloud";
    translateSettings.store.key = "test-api-key";
    translateSettings.store.language = "en";
    translateSettings.store.auto = true;

    const pendingBatchEn = deferred<FetchResponse>();
    const pendingBatchFr = deferred<FetchResponse>();
    const targets: string[] = [];

    host.state.fetchResponder = (url, options) => {
      const body = JSON.parse(String(options?.body ?? "{}"));
      const target = String(body.target ?? body.target_lang ?? "");
      targets.push(`${url.includes("deepl") ? "deepl" : "gcloud"}:${target}`);
      if (body.q?.[0] === "probe message" && target === "en") {
        return {
          status: 200,
          headers: {},
          body: JSON.stringify({ data: { translations: [{ translatedText: "probe translated", detectedSourceLanguage: "es" }] } }),
        };
      }
      if (target === "en") return pendingBatchEn.promise;
      if (target === "fr") return pendingBatchFr.promise;
      return {
        status: 200,
        headers: {},
        body: JSON.stringify({ translations: (body.text ?? []).map((t: string) => ({ text: `deepl:${t}`, detected_source_language: "ES" })) }),
      };
    };

    translate.start();
    host.timers.advance(500);

    // The second message waits behind the cold-start probe and then goes out through translateBatch().
    host.decorate.show("message-content-300000000000000050");
    host.decorate.show("message-content-300000000000000051");
    await Bun.sleep(5);
    expect(targets).toEqual(["gcloud:en", "gcloud:en"]);

    // Switch language to fr while the en batch request is still in flight.
    translateSettings.store.language = "fr";
    translate.onSettingChange?.("language", "fr");
    host.decorate.show("message-content-300000000000000051");
    await Bun.sleep(5);

    // Resolve stale en batch with missing placeholder; recovery for en must be suppressed.
    pendingBatchEn.resolve({
      status: 200,
      headers: {},
      body: JSON.stringify({
        data: { translations: [{ translatedText: "hello example world", detectedSourceLanguage: "es" }] },
      }),
    });
    await Bun.sleep(5);

    expect(targets.filter((t) => t === "gcloud:en")).toHaveLength(2);

    // Switch service to deepl while fr batch is in flight; resolving stale fr batch with missing placeholder must suppress gcloud:fr recovery while deepl:FR proceeds.
    translateSettings.store.service = "deepl";
    translate.onSettingChange?.("service", "deepl");
    const countBeforeFrResolve = targets.length;
    pendingBatchFr.resolve({
      status: 200,
      headers: {},
      body: JSON.stringify({
        data: { translations: [{ translatedText: "bonjour exemple monde", detectedSourceLanguage: "es" }] },
      }),
    });
    await Bun.sleep(5);

    const afterServiceSwitch = targets.slice(countBeforeFrResolve);
    expect(afterServiceSwitch.filter((t) => t.startsWith("gcloud:"))).toEqual([]);
    expect(afterServiceSwitch.some((t) => t === "deepl:FR")).toBe(true);

    await verifyPluginLifecycle({
      plugin: translate,
      host,
    });
  });

  test("translate: stopping while outgoing message translation is queued cancels it and does not send the message", async () => {
    const host = track(createMockHost("translate", translate.permissions));
    const inFlight: ReturnType<typeof deferred<FetchResponse>>[] = [];
    host.state.fetchResponder = () => {
      const next = deferred<FetchResponse>();
      inFlight.push(next);
      return next.promise;
    };

    host.state.storage.set("writing", JSON.stringify(true));
    translate.start();
    host.timers.advance(500);

    // Fill all 7 limiter slots so translateOwn() queues behind them.
    for (let i = 0; i < 7; i++) {
      host.runCommand("translate", { text: `busy-${i}` });
    }
    expect(host.state.fetchCalls).toHaveLength(7);

    const sentPromise = host.outgoing.send("hello outgoing");
    await Bun.sleep(2);

    await verifyPluginLifecycle({
      plugin: translate,
      host,
      afterStop: async () => {
        expect(await sentPromise).toBeNull();
        for (const pending of inFlight) {
          pending.resolve({
            status: 200,
            headers: {},
            body: JSON.stringify({ sentences: [{ trans: "ok" }], src: "en" }),
          });
        }
        await Bun.sleep(5);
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

  test("game-activity: stopping with active toggle timer cancels timer, ignores post-stop account changes and setting changes", async () => {
    const host = track(createMockHost("game-activity", gameActivity.permissions));
    host.account.changeShowActivity(true);
    gameActivity.start();

    const rule = host.state.guiRules.get("game-activity-toggle");
    expect(rule).toBeDefined();
    const clickHandlerId = rule!.payload.find((n: any) => n.on_click !== null)?.on_click as number;
    expect(clickHandlerId).toBeGreaterThan(0);

    // Clicking the button dispatches setShowActivity(false) and arms the 5000ms timeout
    host.fireUiEvent(clickHandlerId, "Click");
    expect(host.account.actions).toEqual([{ showActivity: false }]);
    expect(host.timers.running).toBe(1);

    await verifyPluginLifecycle({
      plugin: gameActivity,
      host,
      advanceTimersMs: 6_000,
      settingChanges: [["unused", true]],
      afterStop: () => {
        // Account change after stop must not re-insert the button
        host.account.changeShowActivity(false);
        expect(host.state.guiRules.size).toBe(0);
      },
    });
  });

  test("game-activity: starts cleanly with null store/account state and tears down without leaks", async () => {
    const host = track(createMockHost("game-activity", gameActivity.permissions));
    host.state.currentUserId = null;
    gameActivity.start();
    expect(host.state.guiRules.has("game-activity-toggle")).toBe(true);

    await verifyPluginLifecycle({
      plugin: gameActivity,
      host,
    });
  });

  test("message-logger: stopping clears kept messages, stops legacy cleanup timer, and ignores post-stop events and setting changes", async () => {
    const host = track(createMockHost("message-logger", messageLogger.permissions));
    host.state.currentUserId = ME;
    // Seed legacy storage keys so removeSavedMessages keeps a 250ms interval running
    host.state.storage.set("ml:1", "old1");
    host.state.storage.set("ml:2", "old2");
    host.state.storage.set("ml:3", "old3");

    messageLogger.start();
    expect(host.timers.running).toBe(1);

    host.loaded.load([
      {
        id: "300000000000000010",
        channel_id: "200",
        guild_id: "300",
        author: { id: FRIEND, username: "friend", bot: false },
        content: "hello before delete",
        attachments: [{ filename: "pic.png" }],
      },
      {
        id: "300000000000000011",
        channel_id: "200",
        guild_id: "300",
        author: { id: FRIEND, username: "friend", bot: false },
        content: "original text",
      },
    ]);

    host.emitGateway("MESSAGE_DELETE", { id: "300000000000000010", channel_id: "200", guild_id: "300" });
    host.emitGateway("MESSAGE_UPDATE", {
      id: "300000000000000011",
      channel_id: "200",
      guild_id: "300",
      content: "edited text",
      edited_timestamp: "2026-12-20T01:00:00Z",
    });
    expect(host.loaded.kept.size).toBe(1);
    host.decorate.show("message-content-300000000000000010");

    await verifyPluginLifecycle({
      plugin: messageLogger,
      host,
      advanceTimersMs: 1_000,
      settingChanges: [
        ["logDeletes", false],
        ["logEdits", false],
      ],
      afterStop: () => {
        host.emitGateway("MESSAGE_DELETE", { id: "300000000000000011", channel_id: "200", guild_id: "300" });
        host.loaded.load([
          {
            id: "300000000000000012",
            channel_id: "200",
            guild_id: "300",
            author: { id: FRIEND, username: "friend", bot: false },
            content: "loaded after stop",
            edited_timestamp: "2026-12-20T02:00:00Z",
          },
        ]);
      },
    });
    expect(messageLoggerSettings.store.logDeletes).toBe(false);
    expect(messageLoggerSettings.store.logEdits).toBe(false);
  });

  test("message-logger: starts cleanly when currentUserId is null", async () => {
    const host = track(createMockHost("message-logger", messageLogger.permissions));
    host.state.currentUserId = null;
    messageLogger.start();

    host.loaded.load([
      {
        id: "300000000000000015",
        channel_id: "200",
        guild_id: "300",
        author: { id: FRIEND, username: "friend", bot: false },
        content: "message with null user",
      },
    ]);
    host.emitGateway("MESSAGE_DELETE", { id: "300000000000000015", channel_id: "200", guild_id: "300" });
    expect(host.loaded.kept.size).toBe(0);

    await verifyPluginLifecycle({
      plugin: messageLogger,
      host,
      advanceTimersMs: 500,
    });
  });

  test("no-track: stopping disables telemetry interception, persists post-stop settings, and starts cleanly with null store", async () => {
    const host = track(createMockHost("no-track", noTrack.permissions));
    host.state.currentUserId = null;
    noTrack.start();

    const blocked = host.emitRestRequest({
      method: "POST",
      path: "/api/v9/science",
      headers: {},
      body: "{}",
    });
    expect(blocked).toBe(false);
    expect(host.runCommand("notrack").ok).toBe(true);

    await verifyPluginLifecycle({
      plugin: noTrack,
      host,
      settingChanges: [
        ["blockScience", false],
        ["blockMetrics", false],
      ],
      afterStop: () => {
        // Inactive REST handler must pass requests through after stop()
        const passed = host.emitRestRequest({
          method: "POST",
          path: "/api/v9/science",
          headers: {},
          body: "{}",
        });
        expect(passed).not.toBe(false);
      },
    });

    expect(noTrackSettings.store.blockScience).toBe(false);
    expect(noTrackSettings.store.blockMetrics).toBe(false);
  });

  test("platform-indicators: stopping removes all decorators and watchers, and onSettingChange after stop() does not re-mount", async () => {
    const host = track(createMockHost("platform-indicators", platformIndicators.permissions));
    host.state.currentUserId = ME;
    host.presences.set(FRIEND, { desktop_status: "online", mobile_status: "idle" });
    host.state.messages.set("300000000000000020", {
      id: "300000000000000020",
      channel_id: "200",
      guild_id: "300",
      author_id: FRIEND,
      content: "hi",
      timestamp: "2026-12-20T00:00:00Z",
      edited_timestamp: null,
      message_type: 0,
      referenced_message_id: null,
      attachments_json: "[]",
      embeds_json: "[]",
      deleted: false,
      received_at_ms: 1,
    });

    platformIndicators.start();
    expect(host.decorate.prefixes.length).toBe(4);
    expect(host.presences.watchers).toBe(1);
    host.decorate.show(`member-row-${FRIEND}`);
    host.decorate.show("message-header-300000000000000020");
    host.presences.set(FRIEND, { desktop_status: "dnd" });
    host.timers.advance(500);

    await verifyPluginLifecycle({
      plugin: platformIndicators,
      host,
      settingChanges: [["showInChat", false]],
      afterStop: () => {
        host.presences.set(FRIEND, { web_status: "online" });
        host.loaded.load([
          {
            id: "300000000000000021",
            channel_id: "200",
            guild_id: "300",
            author: { id: FRIEND, username: "friend", bot: false },
            content: "after stop",
          },
        ]);
      },
    });

    expect(platformIndicatorsSettings.store.showInChat).toBe(false);
    // Restarting picks up showInChat=false (3 places instead of 4)
    platformIndicators.start();
    expect(host.decorate.prefixes.length).toBe(3);
    platformIndicators.stop();
  });

  test("platform-indicators: starts cleanly with null currentUserId and empty store", async () => {
    const host = track(createMockHost("platform-indicators", platformIndicators.permissions));
    host.state.currentUserId = null;
    platformIndicators.start();

    await verifyPluginLifecycle({
      plugin: platformIndicators,
      host,
    });
  });

  test("quick-reply: stopping unregisters keybinds, persists post-stop settings, and starts cleanly with null store", async () => {
    const host = track(createMockHost("quick-reply", quickReply.permissions));
    host.state.currentUserId = null;
    quickReply.start();
    expect(host.state.keybinds).toHaveLength(2);

    const olderBind = host.state.keybinds.find((k) => k.action_id === "quick-reply.older")!;
    host.fireUiEvent(olderBind.handler_id, "Click");
    expect(host.state.replyMoves).toEqual([{ to: "older", ping: true }]);

    await verifyPluginLifecycle({
      plugin: quickReply,
      host,
      settingChanges: [["ping", false]],
    });

    expect(quickReplySettings.store.ping).toBe(false);
    // Restarting picks up persisted ping=false
    quickReply.start();
    const restartedBind = host.state.keybinds.find((k) => k.action_id === "quick-reply.newer")!;
    host.fireUiEvent(restartedBind.handler_id, "Click");
    expect(host.state.replyMoves.at(-1)).toEqual({ to: "newer", ping: false });
    quickReply.stop();
  });

  test("spotify-controls: stopping removes player rule and media watcher, and ignores post-stop media and setting changes", async () => {
    const host = track(createMockHost("spotify-controls", spotifyControls.permissions));
    const trackState: MediaState = {
      title: "Midnight City",
      artist: "M83",
      cover: null,
      playing: true,
      position_ms: 10_000,
      duration_ms: 240_000,
      at_ms: 1_000,
      rate: 1,
      volume: 0.75,
      shuffle: false,
      repeat: "off",
      can: { play: true, previous: true, next: true, seek: true },
    };
    host.media.report(trackState);

    spotifyControls.start();
    expect(host.media.watching).toBe(1);
    const rule = host.state.guiRules.get("player");
    expect(rule).toBeDefined();

    // Trigger an active UI event (play/pause button) before stopping
    const playNode = rule!.payload.find((n: any) => n.key === "play");
    expect(playNode?.on_click).toBeGreaterThan(0);
    host.fireUiEvent(playNode.on_click, "Click");
    expect(host.media.commands).toEqual([{ app: "spotify", command: "pause" }]);

    await verifyPluginLifecycle({
      plugin: spotifyControls,
      host,
      settingChanges: [["showWhilePaused", false]],
      afterStop: () => {
        host.media.report({ ...trackState, playing: false });
        expect(host.state.guiRules.size).toBe(0);
      },
    });
    expect(spotifyControlsSettings.store.showWhilePaused).toBe(false);
  });

  test("spotify-controls: starts cleanly with null currentUserId and no active media", async () => {
    const host = track(createMockHost("spotify-controls", spotifyControls.permissions));
    host.state.currentUserId = null;
    spotifyControls.start();
    expect(host.state.guiRules.size).toBe(0);

    await verifyPluginLifecycle({
      plugin: spotifyControls,
      host,
    });
  });

  test("quick-delete: stopping clears deleteKey, persists post-stop settings without re-enabling, and remounts with updated key", async () => {
    const host = track(createMockHost("quick-delete", quickDelete.permissions));
    quickDelete.start();
    expect(host.state.deleteKey).toBe("backspace");

    quickDelete.onSettingChange?.("key", "delete");
    expect(host.state.deleteKey).toBe("delete");

    await verifyPluginLifecycle({
      plugin: quickDelete,
      host,
      settingChanges: [["key", "backspace"]],
    });

    expect(quickDeleteSettings.store.key).toBe("backspace");

    quickDelete.start();
    expect(host.state.deleteKey).toBe("backspace");
    quickDelete.stop();
    expect(host.state.deleteKey).toBeNull();
  });

  test("quick-delete: starts cleanly with null currentUserId and tears down cleanly", async () => {
    const host = track(createMockHost("quick-delete", quickDelete.permissions));
    host.state.currentUserId = null;
    quickDelete.start();
    expect(host.state.deleteKey).toBe("backspace");

    await verifyPluginLifecycle({
      plugin: quickDelete,
      host,
    });
  });

  test("emoji-cloner: stopping removes expression menu item, closes open modal, and ignores late load/icon completions", async () => {
    const host = track(createMockHost("emoji-cloner", emojiCloner.permissions));
    host.expressions.state.servers = [{ id: "1300000000000000001", name: "Cats", icon: null }];
    emojiCloner.start();
    expect(host.expressions.state.menuItem).not.toBeNull();

    host.expressions.click({
      kind: "emoji",
      id: "1300000000000000300",
      animated: false,
      format: "png",
    });
    expect(host.state.modals.has("clone-expression")).toBe(true);
    expect(host.expressions.state.loads).toHaveLength(1);
    expect(host.expressions.state.iconRequests).toHaveLength(1);

    await verifyPluginLifecycle({
      plugin: emojiCloner,
      host,
      settingChanges: [["unused", true]],
      afterStop: () => {
        host.expressions.finishLoad({ picture: "sunrise/pictures/1.png", name: "late_cat" });
        host.expressions.finishIcons(true);
        expect(host.state.modals.size).toBe(0);
      },
    });
  });

  test("emoji-cloner: starts cleanly with null currentUserId and empty server list", async () => {
    const host = track(createMockHost("emoji-cloner", emojiCloner.permissions));
    host.state.currentUserId = null;
    host.expressions.state.servers = [];
    emojiCloner.start();
    expect(host.expressions.state.menuItem).not.toBeNull();

    await verifyPluginLifecycle({
      plugin: emojiCloner,
      host,
    });
  });
});
