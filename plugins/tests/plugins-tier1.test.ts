import { describe, expect, test } from "bun:test";
import silentTyping, { getBlockedTypingCount } from "../builtin/silent-typing.ts";
import noTrack, { getBlockedTelemetryCount } from "../builtin/no-track.ts";
import { createMockHost } from "./mock-host.ts";

describe("Tier 1 built-in plugins", () => {
  test("SilentTyping is self-contained: registers SVGs, mounts left-of-gift button, toggles rule, and cleans up on stop", () => {
    const host = createMockHost("silent-typing");
    silentTyping.start();

    expect(host.state.svgAssets.has("sunrise/icons/silent-typing/keyboard.svg")).toBe(true);
    expect(host.state.svgAssets.has("sunrise/icons/silent-typing/keyboard-slash.svg")).toBe(true);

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

    expect(host.state.restReqHandlers.length).toBe(0);
    expect(host.state.endpointDroppedHandlers.length).toBe(1);

    // Non-typing REST requests pass through untouched with no JS REST listener registered.
    const msgReq = host.emitRestRequest({ method: "POST", path: "/api/v10/channels/12345/messages", headers: {}, body: "{}" });
    expect(msgReq).not.toBe(false);

    // Native endpoint drops notify SilentTyping via net.onEndpointDropped.
    host.emitEndpointDropped({ method: "POST", path: "/api/v10/channels/12345/typing", headers: {}, body: null });
    host.emitEndpointDropped({ method: "POST", path: "/api/v10/channels/12345/messages", headers: {}, body: "{}" });
    expect(getBlockedTypingCount()).toBe(1);
    expect(host.runCommand("silenttyping").reply_text).toContain("1 blocked");
    expect(host.state.notices.length).toBe(0);

    // Enabling showNoticeOnBlock triggers toast on dropped typing requests.
    silentTyping.onSettingChange?.("showNoticeOnBlock", true);
    host.emitEndpointDropped({ method: "POST", path: "/api/v10/channels/12345/typing", headers: {}, body: null });
    expect(getBlockedTypingCount()).toBe(2);
    expect(host.state.notices.some((n) => n.message === "SilentTyping hid that you are typing")).toBe(true);
    silentTyping.onSettingChange?.("showNoticeOnBlock", false);

    host.fireUiEvent(mounted.handler_id, "Click");
    const afterOff = host.state.chatbarButtons.get("silent-typing-toggle");
    expect(afterOff.active).toBe(false);
    expect(host.state.endpointRules.get("silent-typing:drop-typing")?.action).toBe("pass");
    expect(host.state.restReqHandlers.length).toBe(0);
    expect(host.state.endpointDroppedHandlers.length).toBe(0);
    host.emitEndpointDropped({ method: "POST", path: "/api/v10/channels/12345/typing", headers: {}, body: null });
    expect(getBlockedTypingCount()).toBe(2);

    host.fireUiEvent(afterOff.handler_id, "Click");
    expect(host.state.chatbarButtons.get("silent-typing-toggle")?.active).toBe(true);
    expect(host.state.endpointRules.get("silent-typing:drop-typing")?.action).toBe("drop");
    expect(host.state.restReqHandlers.length).toBe(0);
    expect(host.state.endpointDroppedHandlers.length).toBe(1);

    silentTyping.onSettingChange?.("buttonAnchor", "right-of-emoji");
    expect(host.state.chatbarButtons.get("silent-typing-toggle")?.anchor).toBe("right-of-emoji");
    silentTyping.onSettingChange?.("buttonAnchor", "left-of-gift");
    expect(host.state.chatbarButtons.get("silent-typing-toggle")?.anchor).toBe("left-of-gift");

    silentTyping.stop();
    expect(host.state.chatbarButtons.size).toBe(0);
    expect(host.state.endpointRules.size).toBe(0);
    expect(host.state.restReqHandlers.length).toBe(0);
    expect(host.state.endpointDroppedHandlers.length).toBe(0);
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
});
