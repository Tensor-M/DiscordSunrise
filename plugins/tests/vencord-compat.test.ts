import { describe, expect, test } from "bun:test";
import { ui } from "@sunrise/sdk";
import {
  Badges,
  ChannelStore,
  ChatButtons,
  ContextMenu,
  DataStore,
  Devs,
  Forms,
  GuildMemberStore,
  GuildStore,
  HeaderBar,
  MessageAccessories,
  MessageDecorations,
  MessageEvents,
  MessagePopover,
  MessageStore,
  MessageUpdater,
  Notices,
  OptionType,
  PresenceStore,
  RelationshipStore,
  SelectedChannelStore,
  ServerList,
  Styles,
  UserArea,
  UserStore,
  VoiceStateStore,
  closeAllModals,
  definePlugin,
  definePluginSettings,
  indexGuildId,
  indexMessage,
  openModal,
  resetCompatStoreState,
  setSelectedContext,
} from "@sunrise/vencord-compat";
import { createMockHost } from "./mock-host.ts";

describe("@sunrise/vencord-compat", () => {
  test("maps Vencord stores, events, slots, context menus, commands, styles, and datastore onto host ABI", async () => {
    resetCompatStoreState();
    const host = createMockHost("vc-compat-test");
    host.state.users.set("100000000000000001", {
      id: "100000000000000001",
      username: "tensor",
      discriminator: "0",
      global_name: "Tensor",
      avatar: null,
      bot: false,
      public_flags: 0,
    });
    host.state.guilds.set("300", {
      id: "300",
      name: "Sunrise Lab",
      icon: null,
      owner_id: "100000000000000001",
      member_count: 12,
      features: ["COMMUNITY"],
      roles: {
        "10": { id: "10", guild_id: "300", name: "Mod", color: 0x5865f2, position: 5, permissions: "8", hoist: true },
      },
      hydration: "Full",
    });
    host.state.channels.set("200", {
      id: "200",
      guild_id: "300",
      channel_type: 0,
      name: "general",
      topic: null,
      position: 0,
      parent_id: null,
      nsfw: false,
      last_message_id: "900",
    });
    host.state.members.set("300:100000000000000001", {
      guild_id: "300",
      user_id: "100000000000000001",
      nick: "Chief",
      avatar: null,
      roles: ["10"],
      joined_at: null,
      communication_disabled_until: null,
    });
    const msg = {
      id: "900",
      channel_id: "200",
      guild_id: "300",
      author_id: "100000000000000001",
      content: "hello",
      timestamp: "2026-12-20T00:00:00Z",
      edited_timestamp: null,
      message_type: 0,
      referenced_message_id: null,
      attachments_json: "[]",
      embeds_json: "[]",
      deleted: false,
      received_at_ms: 1,
    };
    host.state.messages.set("900", msg);
    host.state.voiceStates.set("100000000000000001", {
      guild_id: "300",
      channel_id: "777",
      user_id: "100000000000000001",
      session_id: "s1",
      deaf: false,
      mute: false,
      self_deaf: false,
      self_mute: false,
      self_stream: false,
      self_video: false,
    });
    host.state.presences.set("100000000000000001", {
      user_id: "100000000000000001",
      guild_id: "300",
      status: "online",
      desktop_status: "online",
      mobile_status: "idle",
      web_status: null,
      activities: [],
    });
    host.state.relationships.push({
      id: "555",
      relationship_type: 1,
      nickname: null,
      user_id: "555",
    });

    indexGuildId("300");
    indexMessage(msg);
    setSelectedContext("300", "200");

    expect(UserStore.getCurrentUser()?.username).toBe("tensor");
    expect(GuildStore.getGuild("300")?.name).toBe("Sunrise Lab");
    expect(ChannelStore.getChannel("200")?.name).toBe("general");
    expect(GuildMemberStore.getNick("300", "100000000000000001")).toBe("Chief");
    expect(GuildMemberStore.getMemberHighestRole("300", "100000000000000001")?.name).toBe("Mod");
    expect(MessageStore.getMessage("200", "900")?.content).toBe("hello");
    expect(VoiceStateStore.isInChannel("100000000000000001", "777")).toBe(true);
    expect(PresenceStore.getClientStatus("100000000000000001")).toEqual({ desktop: "online", mobile: "idle" });
    expect(RelationshipStore.isFriend("555")).toBe(true);
    expect(SelectedChannelStore.getChannelId()).toBe("200");
    expect(SelectedChannelStore.getVoiceChannelId()).toBe("777");

    const plugin = definePlugin({
      name: "CompatSample",
      description: "Verifies Vencord plugin adapter",
      authors: [Devs.sunrise],
      settings: definePluginSettings({ flag: { type: OptionType.BOOLEAN, default: true } }),
      commands: [
        {
          name: "ping",
          description: "Ping command",
          execute: () => ({ ok: true, reply_text: "pong", send_content: null }),
        },
        {
          name: "roll",
          description: "Has choices",
          options: [
            {
              name: "sides",
              description: "Sides",
              type: 4,
              choices: [
                { name: "six", label: "Six", value: 6 },
                { name: "eight", value: 8 },
              ],
            },
          ],
          execute: ([sides]) => `${sides.name} ${sides.value}`,
        },
      ],
      contextMenus: {
        message: (items) => [...items, ui.text("Inspect")],
      },
      renderMessageDecoration: () => ui.badge("VC"),
      renderMessageAccessory: () => ui.text("Accessory"),
      renderMessagePopoverButton: () => ui.button("Act"),
      renderChatBarButton: () => ui.button("Chat"),
      renderHeaderBarButton: () => ui.button("Hdr"),
      badges: [{ id: "vc-badge", render: () => ui.badge("B") }],
    });

    plugin.start();
    expect(host.runCommand("ping").reply_text).toBe("pong");
    expect(host.runCommand("roll", { sides: 6 }).reply_text).toBe("sides 6");
    expect(host.state.commands.get("roll")?.def.options).toEqual([
      {
        name: "sides",
        description: "Sides",
        option_type: "Integer",
        required: false,
        choices: [
          { name: "Six", value: 6 },
          { name: "eight", value: 8 },
        ],
      },
    ]);
    expect(ContextMenu.build("message").length).toBe(1);
    expect(MessageDecorations.renderAll("900").length).toBe(1);
    expect(MessageAccessories.renderAll("900").length).toBe(1);
    expect(MessagePopover.list().length).toBe(1);

    const offPre = MessageEvents.addPreSendListener((_ch, m) => {
      if (m.content === "block") return { cancel: true };
    });
    expect(MessageEvents.runPreSend("200", { content: "block" })).toBe(false);
    expect(MessageEvents.runPreSend("200", { content: "ok" })).toBe(true);
    offPre();

    const offStyle = Styles.enableStyle("compat.css", ".x { opacity: 0.9; }");
    expect(host.state.styles.has("compat.css")).toBe(true);
    offStyle();

    await DataStore.set("greeting", { hi: true });
    expect(await DataStore.get<{ hi: boolean }>("greeting")).toEqual({ hi: true });
    Notices.showNotice("Compat ready", "Success");
    expect(host.state.notices.at(-1)?.level).toBe("Success");

    openModal({
      id: "vc-modal",
      title: "Compat Modal",
      body: Forms.FormSection(
        { title: "Options" },
        Forms.FormSwitch({ label: "Toggle", checked: true }),
        Forms.FormSelect({ selected: "x", options: [{ label: "X", value: "x" }] }),
      ),
      footer: Forms.FormButton({ label: "Close", variant: "secondary" }),
    });
    expect(host.state.modals.has("vc-modal")).toBe(true);
    closeAllModals();
    expect(host.state.modals.size).toBe(0);

    plugin.stop();
    host.cleanup();
  });

  test("guards duplicate start/stop calls and supports multi-cycle reloads", () => {
    const host = createMockHost("vc-lifecycle-guard");
    let startCount = 0;
    let stopCount = 0;
    let cleanupCount = 0;
    const received: any[] = [];

    const plugin = definePlugin({
      name: "LifecycleGuard",
      description: "Tests duplicate start/stop and multi-cycle reloads",
      commands: [
        {
          name: "guard-cmd",
          description: "Guard command",
          execute: () => "ok",
        },
      ],
      contextMenus: {
        "guard-menu": (items) => [...items, ui.text("Guard")],
      },
      renderMessageAccessory: () => ui.text("GuardAcc"),
      badges: [{ id: "guard-badge", render: () => ui.badge("G") }],
      flux: {
        MESSAGE_CREATE: (event) => {
          received.push(event);
        },
      },
      start() {
        startCount += 1;
        return () => {
          cleanupCount += 1;
        };
      },
      stop() {
        stopCount += 1;
      },
    });

    try {
      // Stopping before start is a no-op.
      plugin.stop();
      expect(stopCount).toBe(0);
      expect(cleanupCount).toBe(0);

      // Calling start twice only registers hooks and invokes def.start once.
      plugin.start();
      plugin.start();
      expect(startCount).toBe(1);
      expect(host.state.commands.size).toBe(1);
      expect(ContextMenu.build("guard-menu").length).toBe(1);
      expect(MessageAccessories.list().length).toBe(1);
      expect(Badges.list().length).toBe(1);
      expect(host.state.gatewayHandlers.length).toBe(1);

      host.emitGateway("MESSAGE_CREATE", { id: "m1" });
      expect(received).toEqual([{ id: "m1" }]);

      // Calling stop twice only cleans up and invokes def.stop once.
      plugin.stop();
      plugin.stop();
      expect(stopCount).toBe(1);
      expect(cleanupCount).toBe(1);
      expect(host.state.commands.size).toBe(0);
      expect(ContextMenu.build("guard-menu").length).toBe(0);
      expect(MessageAccessories.list().length).toBe(0);
      expect(Badges.list().length).toBe(0);
      expect(host.state.gatewayHandlers.length).toBe(0);

      host.emitGateway("MESSAGE_CREATE", { id: "m2" });
      expect(received).toEqual([{ id: "m1" }]);

      // Second reload cycle works cleanly.
      plugin.start();
      expect(startCount).toBe(2);
      expect(host.state.commands.size).toBe(1);
      expect(ContextMenu.build("guard-menu").length).toBe(1);
      expect(MessageAccessories.list().length).toBe(1);
      expect(Badges.list().length).toBe(1);
      expect(host.state.gatewayHandlers.length).toBe(1);

      host.emitGateway("MESSAGE_CREATE", { id: "m3" });
      expect(received).toEqual([{ id: "m1" }, { id: "m3" }]);

      plugin.stop();
      expect(stopCount).toBe(2);
      expect(cleanupCount).toBe(2);
      expect(host.state.commands.size).toBe(0);
      expect(host.state.gatewayHandlers.length).toBe(0);
    } finally {
      host.cleanup();
    }
  });

  test("rolls back partial registrations when def.start throws and allows subsequent start", () => {
    const host = createMockHost("vc-rollback-start");
    let shouldFail = true;
    let startAttempts = 0;
    const seen: any[] = [];

    const plugin = definePlugin({
      name: "RollbackOnStart",
      description: "Verifies transactional rollback when def.start throws",
      commands: [
        {
          name: "rb-cmd",
          description: "Rollback cmd",
          execute: () => "ok",
        },
      ],
      contextMenus: {
        "rb-menu": (items) => [...items, ui.text("RB")],
      },
      renderMessageAccessory: () => ui.text("RBAcc"),
      renderChatBarButton: () => ui.button("RBChat"),
      renderHeaderBarButton: () => ui.button("RBHdr"),
      renderUserAreaButton: () => ui.button("RBUserBtn"),
      renderUserAreaPanel: () => ui.text("RBUserPanel"),
      renderServerListItem: () => ui.text("RBServer"),
      badges: [{ id: "rb-badge", render: () => ui.badge("RB") }],
      flux: {
        MESSAGE_CREATE: (ev) => {
          seen.push(ev);
        },
      },
      start() {
        startAttempts += 1;
        if (shouldFail) {
          throw new Error("boom during start");
        }
      },
    });

    try {
      expect(() => plugin.start()).toThrow("boom during start");
      expect(startAttempts).toBe(1);

      // Zero leaked registrations after failed start.
      expect(host.state.commands.size).toBe(0);
      expect(ContextMenu.build("rb-menu").length).toBe(0);
      expect(MessageAccessories.list().length).toBe(0);
      expect(ChatButtons.list().length).toBe(0);
      expect(HeaderBar.list().length).toBe(0);
      expect(UserArea.buttons.list().length).toBe(0);
      expect(UserArea.panels.list().length).toBe(0);
      expect(ServerList.list().length).toBe(0);
      expect(Badges.list().length).toBe(0);
      expect(host.state.gatewayHandlers.length).toBe(0);

      host.emitGateway("MESSAGE_CREATE", { id: "ignored" });
      expect(seen).toEqual([]);

      // Later start succeeds cleanly.
      shouldFail = false;
      plugin.start();
      expect(startAttempts).toBe(2);
      expect(host.state.commands.size).toBe(1);
      expect(ContextMenu.build("rb-menu").length).toBe(1);
      expect(MessageAccessories.list().length).toBe(1);
      expect(Badges.list().length).toBe(1);
      expect(host.state.gatewayHandlers.length).toBe(1);

      host.emitGateway("MESSAGE_CREATE", { id: "delivered" });
      expect(seen).toEqual([{ id: "delivered" }]);

      plugin.stop();
    } finally {
      host.cleanup();
    }
  });

  test("rolls back earlier registrations when a mid-startup registration throws", () => {
    // Explicit permissions omit GATEWAY_LISTEN so flux registration throws mid-start.
    const plugin = definePlugin({
      name: "RollbackMidStart",
      description: "Verifies rollback when flux registration fails mid-startup",
      permissions: ["STORE_READ", "UI_SLOTS", "COMMANDS"],
      commands: [
        {
          name: "mid-cmd",
          description: "Mid cmd",
          execute: () => "ok",
        },
      ],
      contextMenus: {
        "mid-menu": (items) => [...items, ui.text("Mid")],
      },
      renderMessageDecoration: () => ui.badge("Mid"),
      badges: [{ id: "mid-badge", render: () => ui.badge("M") }],
      flux: {
        MESSAGE_CREATE: () => {},
      },
    });

    const host = createMockHost("vc-rollback-mid", plugin.permissions);
    try {
      expect(() => plugin.start()).toThrow(/GATEWAY_LISTEN/);

      expect(host.state.commands.size).toBe(0);
      expect(ContextMenu.build("mid-menu").length).toBe(0);
      expect(MessageDecorations.list().length).toBe(0);
      expect(Badges.list().length).toBe(0);
      expect(host.state.gatewayHandlers.length).toBe(0);
    } finally {
      host.cleanup();
    }
  });

  test("isolates throwing disposers during stop and still runs remaining disposers and def.stop", () => {
    const host = createMockHost("vc-isolated-stop");
    const calls: string[] = [];

    // Make gateway.off throw during teardown so an earlier-popped disposer fails.
    const origOff = host.raw.gateway.off;
    host.raw.gateway.off = (id) => {
      calls.push("gateway.off");
      origOff(id);
      throw new Error("gateway disposer failed");
    };

    const plugin = definePlugin({
      name: "IsolatedStop",
      description: "Verifies stop runs all disposers and def.stop even when a disposer throws",
      commands: [
        {
          name: "iso-cmd",
          description: "Iso cmd",
          execute: () => "ok",
        },
      ],
      contextMenus: {
        "iso-menu": (items) => [...items, ui.text("Iso")],
      },
      renderMessageAccessory: () => ui.text("IsoAcc"),
      badges: [{ id: "iso-badge", render: () => ui.badge("I") }],
      flux: {
        MESSAGE_CREATE: () => {},
      },
      start() {
        return () => {
          calls.push("start-cleanup");
          throw new Error("cleanup failed");
        };
      },
      stop() {
        calls.push("def.stop");
      },
    });

    try {
      plugin.start();
      expect(host.state.commands.size).toBe(1);
      expect(ContextMenu.build("iso-menu").length).toBe(1);
      expect(MessageAccessories.list().length).toBe(1);
      expect(Badges.list().length).toBe(1);
      expect(host.state.gatewayHandlers.length).toBe(1);

      let caught: unknown;
      try {
        plugin.stop();
      } catch (err) {
        caught = err;
      }

      // Both errors surfaced as AggregateError after all cleanup completed.
      expect(caught).toBeInstanceOf(AggregateError);
      const agg = caught as AggregateError;
      expect(agg.errors.map((e: any) => e.message)).toEqual(["cleanup failed", "gateway disposer failed"]);

      // LIFO order for disposers, followed by def.stop.
      expect(calls).toEqual(["start-cleanup", "gateway.off", "def.stop"]);

      // Every remaining disposer ran despite the earlier throws.
      expect(host.state.commands.size).toBe(0);
      expect(ContextMenu.build("iso-menu").length).toBe(0);
      expect(MessageAccessories.list().length).toBe(0);
      expect(Badges.list().length).toBe(0);
      expect(host.state.gatewayHandlers.length).toBe(0);

      // Subsequent stop is a no-op because started was reset to false.
      plugin.stop();
      expect(calls).toEqual(["start-cleanup", "gateway.off", "def.stop"]);
    } finally {
      host.cleanup();
    }
  });

  test("wires flux events to gateway, populates subscribedEvents, and grants default gateway permissions", () => {
    const received: any[] = [];
    const plugin = definePlugin({
      name: "FluxAndPermissions",
      description: "Verifies flux wiring and default GATEWAY_LISTEN/GATEWAY_REPLAY permissions",
      flux: {
        MESSAGE_CREATE: (event) => received.push(event),
      },
    });

    // Default permissions include GATEWAY_LISTEN and GATEWAY_REPLAY.
    expect(plugin.permissions).toContain("GATEWAY_LISTEN");
    expect(plugin.permissions).toContain("GATEWAY_REPLAY");
    expect(plugin.subscribedEvents).toEqual(["MESSAGE_CREATE"]);

    // Plugin without flux has empty subscribedEvents.
    const noFluxPlugin = definePlugin({
      name: "NoFlux",
      description: "No flux",
      permissions: ["STORE_READ"],
    });
    expect(noFluxPlugin.subscribedEvents).toEqual([]);
    expect(noFluxPlugin.permissions).toEqual(["STORE_READ"]);

    // Enforce exact default plugin permissions on the mock host.
    const host = createMockHost("vc-default-perms", plugin.permissions);
    try {
      host.state.messages.set("901", {
        id: "901",
        channel_id: "200",
        guild_id: "300",
        author_id: "100000000000000001",
        content: "hello replay",
        timestamp: "2026-12-20T00:00:00Z",
        edited_timestamp: null,
        message_type: 0,
        referenced_message_id: null,
        attachments_json: "[]",
        embeds_json: "[]",
        deleted: false,
        received_at_ms: 1,
      });

      plugin.start();

      // Expression-bodied flux handler returning a number does not mutate gateway outcome.
      const outcome = host.emitGateway("MESSAGE_CREATE", { id: "901", content: "hi" });
      expect(outcome).toBe("Pass");
      expect(received).toEqual([{ id: "901", content: "hi" }]);

      // MessageUpdater.updateMessage succeeds under default permissions.
      MessageUpdater.updateMessage("200", "901");
      expect(host.state.replays.length).toBe(1);
      expect(host.state.replays[0]?.eventName).toBe("MESSAGE_UPDATE");
      expect(host.state.replays[0]?.payload.id).toBe("901");
      expect(host.state.replays[0]?.payload.channel_id).toBe("200");

      // After stop, flux listener no longer receives events.
      plugin.stop();
      host.emitGateway("MESSAGE_CREATE", { id: "902", content: "after stop" });
      expect(received).toEqual([{ id: "901", content: "hi" }]);
    } finally {
      host.cleanup();
    }
  });
});
