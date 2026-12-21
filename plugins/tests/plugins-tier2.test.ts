import { describe, expect, test } from "bun:test";
import memberCount from "../builtin/member-count.ts";
import callTimer, { formatDuration } from "../builtin/call-timer.ts";
import permissionsViewer, { computeMemberPermissions, listPermissionNames } from "../builtin/permissions-viewer.ts";
import serverInfo from "../builtin/server-info.ts";
import roleColorEverywhere, { intColorToHex } from "../builtin/role-color-everywhere.ts";
import platformIndicators from "../builtin/platform-indicators.ts";
import typingIndicator from "../builtin/typing-indicator.ts";
import { createMockHost } from "./mock-host.ts";

describe("Tier 2 built-in plugins", () => {
  test("MemberCount tracks total, online, and voice counts", () => {
    const host = createMockHost("member-count");
    memberCount.start();
    host.emitGateway("GUILD_CREATE", {
      id: "300",
      member_count: 50,
      presences: [{ user: { id: "1" }, status: "online" }],
      voice_states: [{ user_id: "1", channel_id: "77" }],
    });
    host.emitGateway("GUILD_MEMBER_ADD", { guild_id: "300" });
    host.emitGateway("PRESENCE_UPDATE", { guild_id: "300", user: { id: "2" }, status: "idle" });
    expect(host.runCommand("membercount", {}, null, "300").reply_text).toBe("51 total, 2 online, 1 in voice");
    expect(host.state.mountedSlots.has("headerbar.action")).toBe(true);
    memberCount.stop();
    host.cleanup();
  });

  test("CallTimer formats durations and mounts user_area.panel during voice", () => {
    const host = createMockHost("call-timer");
    expect(formatDuration(3_725_000, true)).toBe("1:02:05");
    expect(formatDuration(125_000, true)).toBe("02:05");
    callTimer.start();
    host.emitGateway("VOICE_STATE_UPDATE", { user_id: "100000000000000001", channel_id: "700" });
    expect(host.state.mountedSlots.has("user_area.panel")).toBe(true);
    host.emitGateway("VOICE_STATE_UPDATE", { user_id: "100000000000000001", channel_id: null });
    expect(host.state.mountedSlots.has("user_area.panel")).toBe(false);
    callTimer.stop();
    host.cleanup();
  });

  test("PermissionsViewer computes owner and role bitfields accurately", () => {
    const host = createMockHost("permissions-viewer");
    const guild = {
      id: "300",
      name: "Sunrise",
      icon: null,
      owner_id: "10",
      member_count: 5,
      features: ["COMMUNITY"],
      roles: {
        "300": { id: "300", guild_id: "300", name: "@everyone", color: 0, position: 0, permissions: String(1n << 10n), hoist: false },
        "20": { id: "20", guild_id: "300", name: "Speaker", color: 0x22cc88, position: 2, permissions: String((1n << 11n) | (1n << 21n)), hoist: true },
      },
      hydration: "Full" as const,
    };
    const member = {
      guild_id: "300",
      user_id: "99",
      nick: null,
      avatar: null,
      roles: ["20"],
      joined_at: null,
      communication_disabled_until: null,
    };
    host.state.guilds.set("300", guild);
    host.state.members.set("300:99", member);
    const names = listPermissionNames(computeMemberPermissions(guild, member));
    expect(names).toContain("VIEW_CHANNEL");
    expect(names).toContain("SEND_MESSAGES");
    expect(names).toContain("SPEAK");

    permissionsViewer.start();
    const res = host.runCommand("permissions", { guild_id: "300", user_id: "99" });
    expect(res.ok).toBe(true);
    expect(res.reply_text).toContain("SEND_MESSAGES");
    expect(host.state.mountedSlots.has("settings.page")).toBe(true);
    permissionsViewer.stop();
    host.cleanup();
  });

  test("ServerInfo mounts guild summary card", () => {
    const host = createMockHost("server-info");
    host.state.guilds.set("300", {
      id: "300",
      name: "Guild Alpha",
      icon: null,
      owner_id: "100000000000000001",
      member_count: 140,
      features: ["VERIFIED", "COMMUNITY"],
      roles: {},
      hydration: "Full",
    });
    serverInfo.start();
    const res = host.runCommand("serverinfo", { guild_id: "300" });
    expect(res.ok).toBe(true);
    expect(res.reply_text).toContain("Guild Alpha");
    expect(host.state.mountedSlots.has("settings.page")).toBe(true);
    serverInfo.stop();
    host.cleanup();
  });

  test("RoleColorEverywhere resolves highest colored role and registers Path A2 template", () => {
    const host = createMockHost("role-color-everywhere");
    expect(intColorToHex(0x5865f2)).toBe("#5865f2");
    host.state.guilds.set("300", {
      id: "300",
      name: "Colors",
      icon: null,
      owner_id: "1",
      member_count: 3,
      features: [],
      roles: {
        "1": { id: "1", guild_id: "300", name: "Low", color: 0xff0000, position: 1, permissions: 0, hoist: false },
        "2": { id: "2", guild_id: "300", name: "High", color: 0x00ff88, position: 5, permissions: 0, hoist: false },
      },
      hydration: "Full",
    });
    host.state.members.set("300:77", {
      guild_id: "300",
      user_id: "77",
      nick: null,
      avatar: null,
      roles: ["1", "2"],
      joined_at: null,
      communication_disabled_until: null,
    });
    roleColorEverywhere.start();
    expect(host.state.templates.some((t) => t.slot_id === "message.author")).toBe(true);
    host.emitGateway("MESSAGE_CREATE", { id: "9001", guild_id: "300", author: { id: "77" } });
    expect(host.state.meta.get("role-color-everywhere")?.get("9001")?.get("roleColor")).toBe('"#00ff88"');
    roleColorEverywhere.stop();
    host.cleanup();
  });

  test("PlatformIndicators mounts member list icons and profile badge template", () => {
    const host = createMockHost("platform-indicators");
    platformIndicators.start();
    host.emitGateway("PRESENCE_UPDATE", {
      user: { id: "55" },
      status: "online",
      client_status: { desktop: "online", mobile: "dnd" },
    });
    expect(host.state.mountedSlots.has("member_list.decorator")).toBe(true);
    expect(host.state.meta.get("platform-indicators")?.get("55")?.get("platformLabel")).toBe('"D M"');
    platformIndicators.stop();
    host.cleanup();
  });

  test("TypingIndicator tracks active typers and clears on MESSAGE_CREATE", () => {
    const host = createMockHost("typing-indicator");
    host.state.users.set("55", {
      id: "55",
      username: "maya",
      discriminator: "0",
      global_name: "Maya",
      avatar: null,
      bot: false,
      public_flags: 0,
    });
    typingIndicator.start();
    host.emitGateway("TYPING_START", { channel_id: "200", user_id: "55" });
    expect(host.state.mountedSlots.get("channel_list.decorator")?.nodes[0]?.widget_type).toEqual({
      Badge: "Maya typing",
    });
    host.emitGateway("MESSAGE_CREATE", { channel_id: "200", author: { id: "55" } });
    expect(host.state.mountedSlots.has("channel_list.decorator")).toBe(false);
    typingIndicator.stop();
    host.cleanup();
  });
});
