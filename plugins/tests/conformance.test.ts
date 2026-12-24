import { describe, expect, test } from "bun:test";
import {
  createSunriseClient,
  type ChannelRecord,
  type GuildRecord,
  type LoadedMessage,
  type MemberRecord,
  type PresenceRecord,
} from "@sunrise/sdk";
import { builtinPlugins } from "../builtin/index.ts";
import permissionsViewer, { computeMemberPermissions } from "../builtin/permissions-viewer.ts";
import roleColorEverywhere, { resolveHighestRoleColor } from "../builtin/role-color-everywhere.ts";
import serverInfo, { buildServerInfoCard } from "../builtin/server-info.ts";
import platformIndicators, { devicesOf } from "../builtin/platform-indicators.ts";
import messageLogger from "../builtin/message-logger.ts";
import { createMockHost } from "./mock-host.ts";

function snapshotResources(host: ReturnType<typeof createMockHost>) {
  return {
    mountedSlots: host.state.mountedSlots.size,
    mountedTargets: host.state.mountedTargets.size,
    styles: host.state.styles.size,
    commands: host.state.commands.size,
    keybinds: host.state.keybinds.length,
    gatewayHandlers: host.state.gatewayHandlers.length,
    endpointRules: host.state.endpointRules.size,
    chatbarButtons: host.state.chatbarButtons.size,
    guiRules: host.state.guiRules.size,
    modals: host.state.modals.size,
    decorators: host.decorate.prefixes.length,
    timers: host.timers.running,
    titleBarButtons: host.titleBar.buttons.size,
    presenceWatchers: host.presences.watchers,
    loadedListeners: host.loaded.listening,
    outgoingListeners: host.outgoing.listening,
    mediaWatchers: host.media.watching,
    voiceLimit: host.voice.limit === null ? 0 : 1,
  };
}

function assertCleanTeardown(host: ReturnType<typeof createMockHost>) {
  expect(snapshotResources(host)).toEqual({
    mountedSlots: 0,
    mountedTargets: 0,
    styles: 0,
    commands: 0,
    keybinds: 0,
    gatewayHandlers: 0,
    endpointRules: 0,
    chatbarButtons: 0,
    guiRules: 0,
    modals: 0,
    decorators: 0,
    timers: 0,
    titleBarButtons: 0,
    presenceWatchers: 0,
    loadedListeners: 0,
    outgoingListeners: 0,
    mediaWatchers: 0,
    voiceLimit: 0,
  });
}

function seedPartialStore(host: ReturnType<typeof createMockHost>) {
  host.state.currentUserId = null;
  host.state.guilds.set("300", {
    id: "300",
    name: "Partial Guild",
    icon: null,
    owner_id: "10",
    member_count: undefined as unknown as number,
    features: undefined as unknown as string[],
    roles: undefined as unknown as GuildRecord["roles"],
    hydration: "Partial",
  });
  host.state.members.set("300:99", {
    guild_id: "300",
    user_id: "99",
    nick: null,
    avatar: null,
    roles: undefined as unknown as string[],
    joined_at: null,
    communication_disabled_until: null,
  });
  host.state.channels.set("200", {
    id: "200",
    guild_id: null,
    channel_type: 1,
    name: null,
    topic: null,
    position: 0,
    parent_id: null,
    nsfw: false,
    last_message_id: null,
    recipient_ids: undefined as unknown as string[],
  });
  host.state.presences.set("99", {
    user_id: "99",
    guild_id: "300",
    status: "online",
    desktop_status: "online",
    mobile_status: null,
    web_status: null,
    activities: undefined as unknown as PresenceRecord["activities"],
  });
  host.state.messages.set("900", {
    id: "900",
    channel_id: "200",
    guild_id: "300",
    author_id: "99",
    content: "partial",
    timestamp: "2026-12-20T00:00:00Z",
    edited_timestamp: null,
    message_type: 0,
    referenced_message_id: null,
    attachments_json: "[]",
    embeds_json: "[]",
    deleted: false,
    received_at_ms: 1,
  });
}

describe("25-plugin built-in conformance harness", () => {
  test("exports all 25 built-in plugins with unique IDs", () => {
    expect(builtinPlugins.length).toBe(25);
    const ids = new Set(builtinPlugins.map((p) => p.id));
    expect(ids.size).toBe(25);
  });

  for (const plugin of builtinPlugins) {
    describe(`plugin:${plugin.id}`, () => {
      test("starts cleanly, tears down all host resources on stop(), and remounts cleanly", () => {
        const host = createMockHost(plugin.id);
        plugin.settings?.reset();
        try {
          plugin.start();
          const firstStart = snapshotResources(host);

          plugin.stop();
          assertCleanTeardown(host);

          // Remount cycle: stop() -> start() -> stop()
          plugin.start();
          const secondStart = snapshotResources(host);
          expect(secondStart).toEqual(firstStart);

          plugin.stop();
          assertCleanTeardown(host);
        } finally {
          plugin.stop();
          plugin.settings?.reset();
          host.cleanup();
        }
      });

      test("handles null and partial store records, gateway events, commands, and decorators without throwing", () => {
        const host = createMockHost(plugin.id);
        plugin.settings?.reset();
        seedPartialStore(host);
        try {
          expect(() => plugin.start()).not.toThrow();

          // Dispatch partial payloads for every subscribed gateway event.
          const events = new Set([
            ...plugin.subscribedEvents,
            ...host.state.gatewayHandlers.map((h) => h.event),
          ]);
          for (const eventName of events) {
            expect(() => host.emitGateway(eventName, {})).not.toThrow();
            expect(() =>
              host.emitGateway(eventName, {
                id: "900",
                guild_id: "300",
                channel_id: "200",
                user_id: "99",
                author: { id: "99" },
                user: { id: "99" },
              }),
            ).not.toThrow();
          }

          // Exercise registered commands with empty and partial-store args.
          for (const cmdName of host.state.commands.keys()) {
            expect(() => host.runCommand(cmdName, {}, null, null)).not.toThrow();
            expect(() =>
              host.runCommand(cmdName, { guild_id: "300", user_id: "99" }, "200", "300"),
            ).not.toThrow();
          }

          // Exercise registered decorators against partial store IDs.
          for (const prefix of host.decorate.prefixes) {
            expect(() => host.decorate.show(`${prefix}99`)).not.toThrow();
            expect(() => host.decorate.show(`${prefix}200`)).not.toThrow();
            expect(() => host.decorate.show(`${prefix}900`)).not.toThrow();
          }

          // Exercise loaded-message listeners with a partial message omitting author.
          expect(() =>
            host.loaded.load([
              {
                id: "901",
                channel_id: "200",
                guild_id: "300",
                author: undefined as unknown as LoadedMessage["author"],
                content: "partial message",
                timestamp: "2026-12-20T00:00:00Z",
                edited_timestamp: "2026-12-20T00:01:00Z",
                type: 0,
                attachments: [],
              },
            ]),
          ).not.toThrow();

          expect(() => plugin.stop()).not.toThrow();
          assertCleanTeardown(host);
        } finally {
          plugin.stop();
          plugin.settings?.reset();
          host.cleanup();
        }
      });
    });
  }
});

describe("Partial-store null-guard regressions for the 5 affected plugins", () => {
  test("PermissionsViewer handles missing guild.roles, member.roles, and invalid role.permissions", () => {
    const partialGuild = {
      id: "300",
      name: "Partial",
      icon: null,
      owner_id: "10",
      member_count: 1,
      features: [],
      roles: undefined as unknown as GuildRecord["roles"],
      hydration: "Partial" as const,
    };
    const partialMember = {
      guild_id: "300",
      user_id: "99",
      nick: null,
      avatar: null,
      roles: undefined as unknown as string[],
      joined_at: null,
      communication_disabled_until: null,
    };
    expect(computeMemberPermissions(partialGuild, partialMember)).toBe(0n);

    const malformedGuild: GuildRecord = {
      ...partialGuild,
      roles: {
        "300": {
          id: "300",
          guild_id: "300",
          name: "@everyone",
          color: 0,
          position: 0,
          permissions: "not-a-number",
          hoist: false,
        },
        "20": {
          id: "20",
          guild_id: "300",
          name: "Broken",
          color: 0,
          position: 1,
          permissions: undefined as unknown as string,
          hoist: false,
        },
        "21": {
          id: "21",
          guild_id: "300",
          name: "Valid",
          color: 0,
          position: 2,
          permissions: String(1n << 11n),
          hoist: false,
        },
      },
    };
    const memberWithRoles: MemberRecord = { ...partialMember, roles: ["20", "21", "999"] };
    expect(computeMemberPermissions(malformedGuild, memberWithRoles)).toBe(1n << 11n);

    const host = createMockHost("permissions-viewer");
    host.state.guilds.set("300", partialGuild);
    host.state.members.set("300:99", partialMember);
    permissionsViewer.start();
    const res = host.runCommand("permissions", { guild_id: "300", user_id: "99" });
    expect(res.ok).toBe(true);
    expect(res.reply_text).toBe("");
    permissionsViewer.stop();
    host.cleanup();
  });

  test("RoleColorEverywhere returns null when guild.roles or member.roles are missing or null", () => {
    const host = createMockHost("role-color-everywhere");
    const ctx = createSunriseClient("role-color-everywhere");
    host.state.guilds.set("300", {
      id: "300",
      name: "NoRoles",
      icon: null,
      owner_id: "1",
      member_count: 1,
      features: [],
      roles: null as unknown as GuildRecord["roles"],
      hydration: "Partial",
    });
    host.state.members.set("300:77", {
      guild_id: "300",
      user_id: "77",
      nick: null,
      avatar: null,
      roles: null as unknown as string[],
      joined_at: null,
      communication_disabled_until: null,
    });
    expect(resolveHighestRoleColor(ctx, "300", "77")).toBeNull();

    roleColorEverywhere.start();
    expect(() =>
      host.emitGateway("MESSAGE_CREATE", { id: "9001", guild_id: "300", author: { id: "77" } }),
    ).not.toThrow();
    roleColorEverywhere.stop();
    host.cleanup();
  });

  test("ServerInfo defaults missing roles, member_count, and features to empty/zero", () => {
    const host = createMockHost("server-info");
    const ctx = createSunriseClient("server-info");
    const partialGuild: GuildRecord = {
      id: "300",
      name: "Hydrating Guild",
      icon: null,
      owner_id: "10",
      member_count: undefined as unknown as number,
      features: undefined as unknown as string[],
      roles: undefined as unknown as GuildRecord["roles"],
      hydration: "Partial",
    };
    host.state.guilds.set("300", partialGuild);

    expect(() => buildServerInfoCard(ctx, partialGuild)).not.toThrow();
    serverInfo.start();
    const res = host.runCommand("serverinfo", { guild_id: "300" });
    expect(res.ok).toBe(true);
    expect(res.reply_text).toBe("Hydrating Guild (0 members, 0 roles)");
    serverInfo.stop();
    host.cleanup();
  });

  test("PlatformIndicators guards missing channel.recipient_ids and presence.activities", () => {
    const partialPresence: PresenceRecord = {
      user_id: "55",
      guild_id: null,
      status: "online",
      desktop_status: "online",
      mobile_status: null,
      web_status: null,
      activities: undefined as unknown as PresenceRecord["activities"],
    };
    expect(devicesOf(partialPresence).map((d) => d.field)).toEqual(["desktop_status"]);

    const host = createMockHost("platform-indicators", platformIndicators.permissions);
    platformIndicators.settings!.reset();
    platformIndicators.settings!.store.where = "both";
    host.state.channels.set("200", {
      id: "200",
      guild_id: null,
      channel_type: 1,
      name: null,
      topic: null,
      position: 0,
      parent_id: null,
      nsfw: false,
      last_message_id: null,
      recipient_ids: null as unknown as ChannelRecord["recipient_ids"],
    });
    host.state.presences.set("55", partialPresence);

    platformIndicators.start();
    expect(() => host.decorate.show("dm-name-box-200")).not.toThrow();
    expect(() => host.decorate.show("avatar-status-200")).not.toThrow();
    expect(() => host.decorate.show("member-row-55")).not.toThrow();
    platformIndicators.stop();
    platformIndicators.settings!.reset();
    host.cleanup();
  });

  test("MessageLogger ignores partial messages without author and malformed MESSAGE_DELETE_BULK payloads", () => {
    const host = createMockHost("message-logger");
    messageLogger.settings!.reset();
    messageLogger.start();

    host.loaded.load([
      {
        id: "1",
        channel_id: "200",
        guild_id: "300",
        author: undefined as unknown as LoadedMessage["author"],
        content: "missing author",
        timestamp: "2026-12-20T01:00:00Z",
        edited_timestamp: null,
        type: 0,
        attachments: [],
      },
      {
        id: "2",
        channel_id: "200",
        guild_id: "300",
        author: { id: "99", username: "friend" },
        content: "valid message",
        timestamp: "2026-12-20T01:00:00Z",
        edited_timestamp: null,
        type: 0,
        attachments: [],
      },
    ]);

    expect(() => host.emitGateway("MESSAGE_DELETE_BULK", { guild_id: "300" })).not.toThrow();
    expect(() => host.emitGateway("MESSAGE_DELETE_BULK", { ids: null, guild_id: "300" })).not.toThrow();
    expect(() => host.emitGateway("MESSAGE_DELETE", { guild_id: "300" })).not.toThrow();
    expect(() => host.emitGateway("MESSAGE_DELETE", { id: "1", guild_id: "300" })).not.toThrow();
    expect(host.loaded.kept.has("1")).toBe(false);

    // Valid messages still work after malformed payloads.
    expect(host.emitGateway("MESSAGE_DELETE_BULK", { ids: ["2"], guild_id: "300" })).toBe("Pass");
    expect(host.loaded.kept.has("2")).toBe(true);

    messageLogger.stop();
    host.cleanup();
  });
});
