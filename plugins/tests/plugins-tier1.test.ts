import { describe, expect, test } from "bun:test";
import silentTyping, { getBlockedTypingCount } from "../builtin/silent-typing.ts";
import clearUrls, { cleanSingleUrl } from "../builtin/clear-urls.ts";
import noTrack, { getBlockedTelemetryCount } from "../builtin/no-track.ts";
import messageLogger from "../builtin/message-logger.ts";
import translate from "../builtin/translate.ts";
import viewRaw from "../builtin/view-raw.ts";
import relationshipNotifier from "../builtin/relationship-notifier.ts";
import { createMockHost } from "./mock-host.ts";

describe("Tier 1 built-in plugins", () => {
  test("SilentTyping is self-contained: registers SVGs, mounts left-of-gift button, toggles rule, and cleans up on stop", () => {
    const host = createMockHost("silent-typing");
    silentTyping.start();

    expect(host.state.svgAssets.has("sunrise/icons/silent-typing/keyboard.svg")).toBe(true);
    expect(host.state.svgAssets.has("sunrise/icons/silent-typing/keyboard-slash.svg")).toBe(true);
    expect(host.state.silentTypingEnabled).toBe(false);

    const mounted = host.state.chatbarButtons.get("silent-typing-toggle");
    expect(mounted).toBeDefined();
    expect(mounted.anchor).toBe("left-of-gift");
    expect(mounted.svg_asset_path).toBe("sunrise/icons/silent-typing/keyboard.svg");
    expect(mounted.active_svg_asset_path).toBe("sunrise/icons/silent-typing/keyboard-slash.svg");
    expect(mounted.active).toBe(true);

    const initialRule = host.state.endpointRules.get("silent-typing:drop-typing");
    expect(initialRule).toEqual({
      rule_id: "silent-typing:drop-typing",
      plugin_id: "silent-typing",
      method: "POST",
      path_pattern: "/channels/*/typing",
      action: "drop",
    });

    const typingReq = host.emitRestRequest({ method: "POST", path: "/api/v10/channels/12345/typing", headers: {}, body: null });
    const msgReq = host.emitRestRequest({ method: "POST", path: "/api/v10/channels/12345/messages", headers: {}, body: "{}" });
    expect(typingReq).toBe(false);
    expect(msgReq).not.toBe(false);
    expect(getBlockedTypingCount()).toBe(1);
    expect(host.runCommand("silenttyping").reply_text).toContain("1 blocked");

    host.fireUiEvent(mounted.handler_id, "Click");
    const afterOff = host.state.chatbarButtons.get("silent-typing-toggle");
    expect(afterOff.active).toBe(false);
    expect(host.state.endpointRules.get("silent-typing:drop-typing")?.action).toBe("pass");
    expect(host.emitRestRequest({ method: "POST", path: "/api/v10/channels/12345/typing", headers: {}, body: null })).not.toBe(false);

    host.fireUiEvent(afterOff.handler_id, "Click");
    expect(host.state.chatbarButtons.get("silent-typing-toggle")?.active).toBe(true);
    expect(host.state.endpointRules.get("silent-typing:drop-typing")?.action).toBe("drop");

    silentTyping.onSettingChange?.("buttonAnchor", "right-of-emoji");
    expect(host.state.chatbarButtons.get("silent-typing-toggle")?.anchor).toBe("right-of-emoji");
    silentTyping.onSettingChange?.("buttonAnchor", "left-of-gift");
    expect(host.state.chatbarButtons.get("silent-typing-toggle")?.anchor).toBe("left-of-gift");

    silentTyping.stop();
    expect(host.state.chatbarButtons.size).toBe(0);
    expect(host.state.endpointRules.size).toBe(0);
    host.cleanup();
  });

  test("ClearURLs strips tracker params on incoming gateway and outgoing REST", () => {
    const host = createMockHost("clear-urls");
    expect(cleanSingleUrl("https://example.com/a?utm_source=x&id=42&fbclid=abc#top")).toBe(
      "https://example.com/a?id=42#top",
    );
    clearUrls.start();
    const gwOut = host.emitGateway("MESSAGE_CREATE", {
      id: "1",
      content: "check https://x.com/post/1?s=20&t=abc",
    });
    const parsedGw = JSON.parse(gwOut);
    expect(JSON.parse(parsedGw.MutateJson).content).toBe("check https://x.com/post/1");

    const restOut = host.emitRestRequest({
      method: "POST",
      path: "/channels/200/messages",
      headers: {},
      body: JSON.stringify({ content: "visit https://site.test/?gclid=123&page=2" }),
    });
    expect(restOut).not.toBe(false);
    expect(JSON.parse((restOut as any).body!).content).toBe("visit https://site.test/?page=2");
    clearUrls.stop();
    host.cleanup();
  });

  test("NoTrack blocks science, metrics, and Sentry telemetry requests", () => {
    const host = createMockHost("no-track");
    noTrack.start();
    expect(host.emitRestRequest({ method: "POST", path: "/api/v10/science", headers: {}, body: "{}" })).toBe(false);
    expect(host.emitRestRequest({ method: "POST", path: "/api/v10/metrics", headers: {}, body: "{}" })).toBe(false);
    expect(host.emitRestRequest({ method: "POST", path: "https://sentry.io/api/1/envelope/", headers: {}, body: "{}" })).toBe(false);
    expect(host.emitRestRequest({ method: "GET", path: "/api/v10/users/@me", headers: {}, body: null })).not.toBe(false);
    expect(getBlockedTelemetryCount()).toBe(3);
    noTrack.stop();
    host.cleanup();
  });

  test("MessageLogger persists edits and deletes, mounts collapsible diff VNodes, and queues synthetic replay", () => {
    const host = createMockHost("message-logger");
    messageLogger.start();
    expect(host.state.styles.has("message-logger.style")).toBe(true);

    host.emitGateway("MESSAGE_CREATE", {
      id: "5001",
      channel_id: "200",
      guild_id: "300",
      author: { id: "99", bot: false },
      content: "original text",
      timestamp: "2026-12-20T01:00:00Z",
    });
    host.emitGateway("MESSAGE_UPDATE", {
      id: "5001",
      channel_id: "200",
      content: "edited text",
      edited_timestamp: "2026-12-20T01:01:00Z",
    });

    const accBefore = host.state.mountedSlots.get("message.accessory");
    expect(accBefore).toBeDefined();
    const toggleBtn = accBefore!.nodes.find((n) => typeof n.widget_type === "object" && "Button" in n.widget_type);
    expect(toggleBtn?.on_click).not.toBeNull();
    host.fireUiEvent(toggleBtn!.on_click!, "Click");

    const accExpanded = host.state.mountedSlots.get("message.accessory");
    expect(
      accExpanded!.nodes.some((n) => typeof n.widget_type === "object" && "Text" in n.widget_type && n.widget_type.Text.includes("original text")),
    ).toBe(true);

    const delOutcome = host.emitGateway("MESSAGE_DELETE", { id: "5001", channel_id: "200" });
    expect(delOutcome).toBe("Drop");
    expect(host.state.replays.length).toBe(1);
    expect(host.state.replays[0].eventName).toBe("MESSAGE_UPDATE");
    expect(host.state.replays[0].payload.sunrise_deleted).toBe(true);
    expect(host.state.storage.has("ml:msg:5001")).toBe(true);
    expect(host.runCommand("ml-stats").reply_text).toContain("1 deleted, 1 edited");

    messageLogger.stop();
    host.cleanup();
  });

  test("Translate uses secret vault API key, caches results, and mounts message.accessory card", () => {
    const host = createMockHost("translate");
    host.state.messages.set("7001", {
      id: "7001",
      channel_id: "200",
      guild_id: "300",
      author_id: "99",
      content: "bonjour monde",
      timestamp: "2026-12-20T00:00:00Z",
      edited_timestamp: null,
      message_type: 0,
      referenced_message_id: null,
      attachments_json: "[]",
      embeds_json: "[]",
      deleted: false,
      received_at_ms: 1,
    });
    host.state.fetchResponder = () => ({
      status: 200,
      headers: {},
      body: JSON.stringify({ translatedText: "hello world", detectedLanguage: { language: "fr" } }),
    });
    translate.start();
    translate.onSettingChange?.("apiKey", "vault-secret-123");
    expect(host.state.secrets.get("translate.apiKey")).toBe("vault-secret-123");

    const res = host.runCommand("translate", { message_id: "7001", target: "en" });
    expect(res.ok).toBe(true);
    expect(res.reply_text).toBe("hello world");
    expect(host.state.mountedSlots.has("message.accessory")).toBe(true);
    expect(host.state.fetchCalls.length).toBe(1);

    const cached = host.runCommand("translate", { message_id: "7001", target: "en" });
    expect(cached.reply_text).toBe("hello world");
    expect(host.state.fetchCalls.length).toBe(1);
    translate.stop();
    host.cleanup();
  });

  test("ViewRaw renders JSON CodeBlock from store cache and REST fallback", () => {
    const host = createMockHost("view-raw");
    host.state.restResponder = () => ({
      status: 200,
      headers: {},
      body: JSON.stringify([{ id: "8888", content: "fetched from rest" }]),
    });
    viewRaw.start();
    const res = host.runCommand("viewraw", { type: "message", id: "8888" }, "200");
    expect(res.ok).toBe(true);
    expect(res.reply_text).toContain("fetched from rest");
    const slot = host.state.mountedSlots.get("message.accessory");
    expect(slot?.nodes.some((n) => typeof n.widget_type === "object" && "CodeBlock" in n.widget_type)).toBe(true);
    viewRaw.stop();
    host.cleanup();
  });

  test("RelationshipNotifier alerts on removals and ignores unavailable guild outages", () => {
    const host = createMockHost("relationship-notifier");
    relationshipNotifier.start();
    host.emitGateway("READY", {
      relationships: [{ id: "42", type: 1, user: { id: "42", username: "Sam" } }],
      guilds: [{ id: "300", name: "Core Guild" }],
    });
    host.emitGateway("GUILD_DELETE", { id: "300", unavailable: true });
    expect(host.state.notices.length).toBe(0);

    host.emitGateway("RELATIONSHIP_REMOVE", { id: "42" });
    host.emitGateway("GUILD_DELETE", { id: "300", unavailable: false });
    host.emitGateway("CHANNEL_DELETE", { id: "901", type: 3, name: "Weekend Squad" });
    expect(host.state.notices.length).toBe(3);
    expect(host.runCommand("relhistory").reply_text).toContain("Weekend Squad");
    relationshipNotifier.stop();
    host.cleanup();
  });
});
