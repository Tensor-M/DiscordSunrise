import { afterEach, describe, expect, test } from "bun:test";
import type { FetchResponse } from "@sunrise/sdk";
import callTimer, { settings as callTimerSettings } from "../builtin/call-timer.ts";
import customRpc, { settings as customRpcSettings } from "../builtin/custom-rpc.ts";
import memberCount, { settings as memberCountSettings } from "../builtin/member-count.ts";
import quickCss, { settings as quickCssSettings } from "../builtin/quick-css.ts";
import readAll, { settings as readAllSettings } from "../builtin/read-all-notifications.ts";
import silentTyping, { settings as silentTypingSettings } from "../builtin/silent-typing.ts";
import translate, { settings as translateSettings } from "../builtin/translate.ts";
import typingIndicator, { settings as typingIndicatorSettings } from "../builtin/typing-indicator.ts";
import viewRaw, { settings as viewRawSettings } from "../builtin/view-raw.ts";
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
    customRpcSettings.reset();
    memberCountSettings.reset();
    quickCssSettings.reset();
    readAllSettings.reset();
    silentTypingSettings.reset();
    translateSettings.reset();
    typingIndicatorSettings.reset();
    viewRawSettings.reset();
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

  test("view-raw: stopping after inspecting user, channel, guild, and message unmounts both slots", async () => {
    const host = track(createMockHost("view-raw", viewRaw.permissions));
    host.state.users.set("42", {
      id: "42",
      username: "alex",
      discriminator: "0",
      global_name: "Alex",
      avatar: null,
      bot: false,
      public_flags: 0,
    });
    host.state.channels.set("200", {
      id: "200",
      guild_id: "300",
      name: "general",
      channel_type: 0,
      topic: null,
      parent_id: null,
      position: 0,
      nsfw: false,
    });
    host.state.guilds.set("300", {
      id: "300",
      name: "Sunrise",
      icon: null,
      owner_id: "42",
      member_count: 10,
      features: [],
      roles: {},
      hydration: "Full",
    });
    host.state.messages.set("900", {
      id: "900",
      channel_id: "200",
      guild_id: "300",
      author_id: "42",
      content: "hello",
      timestamp: "2026-12-20T00:00:00Z",
      edited_timestamp: null,
      message_type: 0,
      referenced_message_id: null,
      attachments_json: "[]",
      embeds_json: "[]",
      deleted: false,
      received_at_ms: 1,
    });

    viewRaw.start();
    expect(host.runCommand("viewraw", { type: "message", id: "900" }).ok).toBe(true);
    expect(host.runCommand("viewraw", { type: "user", id: "42" }).ok).toBe(true);
    expect(host.runCommand("viewraw", { type: "channel", id: "200" }).ok).toBe(true);
    expect(host.runCommand("viewraw", { type: "guild", id: "300" }).ok).toBe(true);
    expect(host.state.mountedSlots.has("message.accessory")).toBe(true);
    expect(host.state.mountedSlots.has("settings.page")).toBe(true);

    await verifyPluginLifecycle({
      plugin: viewRaw,
      host,
    });
  });

  test("member-count: stopping removes memberCount and onlineCount metadata and unmounts headerbar.action", async () => {
    const host = track(createMockHost("member-count", memberCount.permissions));
    memberCount.start();

    host.emitGateway("GUILD_CREATE", {
      id: "300",
      member_count: 100,
      presences: [{ user: { id: "1" }, status: "online" }],
      voice_states: [],
    });
    host.emitGateway("GUILD_CREATE", {
      id: "301",
      member_count: 25,
      presences: [],
      voice_states: [],
    });
    expect(host.state.meta.get("member-count")?.get("300")?.get("memberCount")).toBe("100");
    expect(host.state.meta.get("member-count")?.get("301")?.get("onlineCount")).toBe("0");

    await verifyPluginLifecycle({
      plugin: memberCount,
      host,
    });
  });

  test("typing-indicator: clearing one channel preserves others and stop() clears all typingCount metadata", async () => {
    const host = track(createMockHost("typing-indicator", typingIndicator.permissions));
    host.state.users.set("55", {
      id: "55",
      username: "maya",
      discriminator: "0",
      global_name: "Maya",
      avatar: null,
      bot: false,
      public_flags: 0,
    });
    host.state.users.set("56", {
      id: "56",
      username: "sam",
      discriminator: "0",
      global_name: "Sam",
      avatar: null,
      bot: false,
      public_flags: 0,
    });

    typingIndicator.start();
    host.emitGateway("TYPING_START", { channel_id: "200", user_id: "55" });
    host.emitGateway("TYPING_START", { channel_id: "201", user_id: "56" });
    expect(host.state.mountedTargets.has("channel_list.decorator:200")).toBe(true);
    expect(host.state.mountedTargets.has("channel_list.decorator:201")).toBe(true);

    // Clearing channel 200 must keep channel 201 mounted
    host.emitGateway("MESSAGE_CREATE", { channel_id: "200", author: { id: "55" } });
    expect(host.state.mountedTargets.has("channel_list.decorator:200")).toBe(false);
    expect(host.state.mountedTargets.has("channel_list.decorator:201")).toBe(true);
    expect(host.state.meta.get("typing-indicator")?.get("201")?.get("typingCount")).toBe("1");

    await verifyPluginLifecycle({
      plugin: typingIndicator,
      host,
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

  test("quick-css: onSettingChange after stop() persists settings without injecting or toggling stylesheets", async () => {
    const host = track(createMockHost("quick-css", quickCss.permissions));
    quickCss.start();

    await verifyPluginLifecycle({
      plugin: quickCss,
      host,
      settingChanges: [
        ["css", "@layer user { :root { --gap: 8px; } }"],
        ["enabled", false],
      ],
    });

    // Restarting loads the updated CSS and enabled state from storage
    quickCss.start();
    expect(host.state.styles.get("quick-css.user")?.source).toBe("@layer user { :root { --gap: 8px; } }");
    expect(host.state.styles.get("quick-css.user")?.enabled).toBe(false);
    quickCss.stop();
  });

  test("custom-rpc: onSettingChange after stop() persists settings without publishing or clearing RPC activity", async () => {
    const host = track(createMockHost("custom-rpc", customRpc.permissions));
    customRpc.start();

    await verifyPluginLifecycle({
      plugin: customRpc,
      host,
      settingChanges: [
        ["appName", "UpdatedApp"],
        ["details", "In Menu"],
        ["enabled", true],
      ],
    });

    expect(customRpcSettings.store.appName).toBe("UpdatedApp");
    expect(customRpcSettings.store.details).toBe("In Menu");

    // Restarting publishes the updated activity
    customRpc.start();
    expect(host.state.rpcActivity?.name).toBe("UpdatedApp");
    expect(host.state.rpcActivity?.details).toBe("In Menu");
    customRpc.stop();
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
