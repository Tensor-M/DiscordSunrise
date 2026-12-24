import { afterEach, describe, expect, test } from "bun:test";
import { setSunriseHost, ui } from "@sunrise/sdk";
import {
  Badges,
  ChannelStore,
  ChatButtons,
  Commands,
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
  resetCompatApiState,
  resetCompatStoreState,
  setSelectedContext,
} from "@sunrise/vencord-compat";
import { createMockHost } from "./mock-host.ts";

describe("@sunrise/vencord-compat", () => {
  afterEach(() => {
    resetCompatApiState();
    resetCompatStoreState();
    setSunriseHost(null);
  });

  test("maps Vencord stores, events, slots, context menus, commands, styles, and datastore onto host ABI", async () => {
    resetCompatApiState();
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

  test("stopping one definePlugin leaves other active plugins' slots, commands, and context menus intact", () => {
    const host = createMockHost("multi-plugin-host");

    const pluginA = definePlugin({
      name: "PluginA",
      description: "First plugin",
      commands: [{ name: "alpha", description: "Alpha cmd", execute: () => "from-a" }],
      contextMenus: {
        message: (items) => [...items, ui.text("MenuA")],
      },
      renderMessageDecoration: () => ui.badge("A"),
      renderMessageAccessory: () => ui.text("AccA"),
      renderChatBarButton: () => ui.button("ChatA"),
      renderHeaderBarButton: () => ui.button("HdrA"),
      renderUserAreaButton: () => ui.button("UserBtnA"),
      renderUserAreaPanel: () => ui.text("UserPanelA"),
      renderServerListItem: () => ui.text("ServerA"),
      renderMessagePopoverButton: () => ui.button("PopA"),
      badges: [{ id: "badge-a", render: () => ui.badge("BA") }],
    });

    const pluginB = definePlugin({
      name: "PluginB",
      description: "Second plugin",
      commands: [{ name: "beta", description: "Beta cmd", execute: () => "from-b" }],
      contextMenus: {
        message: (items) => [...items, ui.text("MenuB")],
      },
      renderMessageDecoration: () => ui.badge("B"),
      renderMessageAccessory: () => ui.text("AccB"),
      renderChatBarButton: () => ui.button("ChatB"),
      renderHeaderBarButton: () => ui.button("HdrB"),
      renderUserAreaButton: () => ui.button("UserBtnB"),
      renderUserAreaPanel: () => ui.text("UserPanelB"),
      renderServerListItem: () => ui.text("ServerB"),
      renderMessagePopoverButton: () => ui.button("PopB"),
      badges: [{ id: "badge-b", render: () => ui.badge("BB") }],
    });

    pluginA.start();
    pluginB.start();

    // Mount slot targets for message 900 before stopping plugin A.
    expect(MessageDecorations.renderAll("900").length).toBe(2);
    expect(MessageAccessories.renderAll("900").length).toBe(2);
    expect(host.state.mountedTargets.has("message.time:900")).toBe(true);
    expect(host.state.mountedTargets.has("message.accessory:900")).toBe(true);

    // Stop plugin A; plugin B must remain fully functional and mounted targets intact.
    pluginA.stop();

    expect(host.state.commands.has("alpha")).toBe(false);
    expect(host.state.commands.has("beta")).toBe(true);
    expect(host.runCommand("beta").reply_text).toBe("from-b");
    expect(host.state.commands.get("beta")?.def.plugin_id).toBe("plugin-b");

    expect(host.state.mountedTargets.has("message.time:900")).toBe(true);
    expect(host.state.mountedTargets.has("message.accessory:900")).toBe(true);

    expect(MessageDecorations.list().map((e) => e.id)).toEqual(["plugin-b"]);
    expect(MessageAccessories.list().map((e) => e.id)).toEqual(["plugin-b"]);
    expect(MessagePopover.list().map((e) => e.id)).toEqual(["plugin-b"]);
    expect(ChatButtons.list().map((e) => e.id)).toEqual(["plugin-b"]);
    expect(HeaderBar.list().map((e) => e.id)).toEqual(["plugin-b"]);
    expect(UserArea.buttons.list().map((e) => e.id)).toEqual(["plugin-b"]);
    expect(UserArea.panels.list().map((e) => e.id)).toEqual(["plugin-b"]);
    expect(ServerList.list().map((e) => e.id)).toEqual(["plugin-b"]);
    expect(Badges.list().map((e) => e.id)).toEqual(["badge-b"]);

    const menuItems = ContextMenu.build("message");
    expect(menuItems.length).toBe(1);
    expect(menuItems[0]?.tag).toEqual({ Text: "MenuB" });

    pluginB.stop();
    expect(host.state.commands.size).toBe(0);
    expect(ContextMenu.listNavIds()).toEqual([]);
    host.cleanup();
  });

  test("stale and duplicate disposers leave newer registrations intact across all registries", () => {
    const host = createMockHost("stale-disposer-host");

    // 1. slotRegistry: overwriting the same id and calling the old disposer does not clobber the new entry or unmount it.
    const disposeSlot1 = MessageDecorations.add("shared-slot", () => ui.badge("v1"), { targetId: "100" });
    const disposeSlot2 = MessageDecorations.add("shared-slot", () => ui.badge("v2"), { targetId: "100" });
    disposeSlot1();
    disposeSlot1();
    expect(MessageDecorations.list().length).toBe(1);
    expect(host.state.mountedTargets.has("message.time:100")).toBe(true);
    disposeSlot2();
    expect(MessageDecorations.list().length).toBe(0);
    expect(host.state.mountedTargets.has("message.time:100")).toBe(false);
    // Duplicate call after re-adding is a no-op.
    const disposeSlot3 = MessageDecorations.add("shared-slot", () => ui.badge("v3"), { targetId: "100" });
    disposeSlot2();
    expect(MessageDecorations.list().length).toBe(1);
    expect(host.state.mountedTargets.has("message.time:100")).toBe(true);
    disposeSlot3();

    // 2. MessageEvents: duplicate and stale disposers do not remove a newer registration of the same function.
    let preSendCalls = 0;
    const preSendFn = () => {
      preSendCalls += 1;
    };
    const offSend1 = MessageEvents.addPreSendListener(preSendFn);
    offSend1();
    const offSend2 = MessageEvents.addPreSendListener(preSendFn);
    offSend1(); // duplicate call
    MessageEvents.runPreSend("200", { content: "hi" });
    expect(preSendCalls).toBe(1);

    // Stale disposer after manual removePreSendListener + re-add.
    const offSend3 = MessageEvents.addPreSendListener(preSendFn);
    MessageEvents.removePreSendListener(preSendFn); // removes offSend2
    MessageEvents.removePreSendListener(preSendFn); // removes offSend3
    const offSend4 = MessageEvents.addPreSendListener(preSendFn);
    offSend3(); // stale first call
    preSendCalls = 0;
    MessageEvents.runPreSend("200", { content: "hi" });
    expect(preSendCalls).toBe(1);
    offSend2();
    offSend4();

    let preEditCalls = 0;
    const preEditFn = () => {
      preEditCalls += 1;
    };
    const offEdit1 = MessageEvents.addPreEditListener(preEditFn);
    offEdit1();
    const offEdit2 = MessageEvents.addPreEditListener(preEditFn);
    offEdit1();
    MessageEvents.runPreEdit("200", "900", { content: "edited" });
    expect(preEditCalls).toBe(1);
    offEdit2();

    // 3. ContextMenu: duplicate and stale disposers do not remove a newer registration of the same patch.
    const patch = (items: any[]) => [...items, ui.text("Item")];
    const offMenu1 = ContextMenu.addContextMenuPatch("channel", patch);
    offMenu1();
    const offMenu2 = ContextMenu.addContextMenuPatch("channel", patch);
    offMenu1();
    expect(ContextMenu.build("channel").length).toBe(1);
    offMenu2();
    expect(ContextMenu.listNavIds()).toEqual([]);

    // 4. Commands: stale disposer after command name override leaves newer command intact.
    const offCmd1 = Commands.registerCommand({ name: "dup", description: "v1", execute: () => "v1" }, "p1");
    const offCmd2 = Commands.registerCommand({ name: "dup", description: "v2", execute: () => "v2" }, "p2");
    offCmd1();
    offCmd1();
    expect(host.state.commands.has("dup")).toBe(true);
    expect(host.runCommand("dup").reply_text).toBe("v2");
    offCmd2();
    expect(host.state.commands.has("dup")).toBe(false);
    // Duplicate call after re-registering does not remove the newer registration.
    const offCmd3 = Commands.registerCommand({ name: "dup", description: "v3", execute: () => "v3" }, "p3");
    offCmd2();
    expect(host.runCommand("dup").reply_text).toBe("v3");
    offCmd3();

    host.cleanup();
  });

  test("slotRegistry and Commands do not throw when no raw host is mounted", () => {
    setSunriseHost(null);

    expect(() => {
      const disposeTargeted = MessageDecorations.add("no-host-targeted", () => ui.badge("T"), { targetId: "123" });
      const disposePlain = MessageDecorations.add("no-host-plain", () => ui.badge("P"));
      const nodes = MessageDecorations.renderAll("123");
      expect(nodes.length).toBe(2);
      disposeTargeted();
      MessageDecorations.remove("no-host-plain");
      MessageDecorations.remove("missing-id");
      disposePlain();

      const disposeCmd = Commands.registerCommand({ name: "offline", description: "No host", execute: () => "ok" });
      disposeCmd();
      Commands.unregisterAll();
    }).not.toThrow();
  });

  test("throwing and self-unsubscribing callbacks do not prevent subsequent callbacks from running", () => {
    const host = createMockHost("isolation-host");

    // 1. MessageEvents.runPreSend
    const sendOrder: string[] = [];
    let offSelfSend: (() => void) | null = null;
    offSelfSend = MessageEvents.addPreSendListener(() => {
      sendOrder.push("self-unsub");
      offSelfSend?.();
    });
    MessageEvents.addPreSendListener(() => {
      sendOrder.push("throws");
      throw new Error("boom");
    });
    MessageEvents.addPreSendListener(() => {
      sendOrder.push("after");
      return { cancel: true };
    });
    expect(MessageEvents.runPreSend("200", { content: "msg" })).toBe(false);
    expect(sendOrder).toEqual(["self-unsub", "throws", "after"]);

    // 2. MessageEvents.runPreEdit
    const editOrder: string[] = [];
    let offSelfEdit: (() => void) | null = null;
    offSelfEdit = MessageEvents.addPreEditListener(() => {
      editOrder.push("self-unsub");
      offSelfEdit?.();
    });
    MessageEvents.addPreEditListener(() => {
      editOrder.push("throws");
      throw new Error("edit boom");
    });
    MessageEvents.addPreEditListener(() => {
      editOrder.push("after");
      return { cancel: true };
    });
    expect(MessageEvents.runPreEdit("200", "900", { content: "edit" })).toBe(false);
    expect(editOrder).toEqual(["self-unsub", "throws", "after"]);

    // 3. ContextMenu.build
    const menuOrder: string[] = [];
    let offSelfMenu: (() => void) | null = null;
    offSelfMenu = ContextMenu.addContextMenuPatch("user", (items) => {
      menuOrder.push("self-unsub");
      offSelfMenu?.();
      return [...items, ui.text("First")];
    });
    ContextMenu.addContextMenuPatch("user", () => {
      menuOrder.push("throws");
      throw new Error("menu boom");
    });
    ContextMenu.addContextMenuPatch("user", (items) => {
      menuOrder.push("after");
      return [...items, ui.text("Last")];
    });
    const built = ContextMenu.build("user");
    expect(menuOrder).toEqual(["self-unsub", "throws", "after"]);
    expect(built.map((n) => n.tag)).toEqual([{ Text: "First" }, { Text: "Last" }]);

    // 4. slotRegistry.renderAll
    const slotOrder: string[] = [];
    let offSelfSlot: (() => void) | null = null;
    offSelfSlot = MessageDecorations.add("self-unsub", () => {
      slotOrder.push("self-unsub");
      offSelfSlot?.();
      return ui.badge("First");
    });
    MessageDecorations.add("throws", () => {
      slotOrder.push("throws");
      throw new Error("render boom");
    });
    MessageDecorations.add("after", () => {
      slotOrder.push("after");
      return ui.badge("Last");
    });
    const rendered = MessageDecorations.renderAll("900");
    expect(slotOrder).toEqual(["self-unsub", "throws", "after"]);
    expect(rendered.length).toBe(2);

    host.cleanup();
  });

  test("ContextMenu prunes empty navId keys when the last patch is removed", () => {
    const patch1 = (items: any[]) => [...items, ui.text("1")];
    const patch2 = (items: any[]) => [...items, ui.text("2")];

    const off1 = ContextMenu.addContextMenuPatch("guild-context", patch1);
    ContextMenu.addContextMenuPatch("guild-context", patch2);
    expect(ContextMenu.listNavIds()).toEqual(["guild-context"]);

    off1();
    expect(ContextMenu.listNavIds()).toEqual(["guild-context"]);

    ContextMenu.removeContextMenuPatch("guild-context", patch2);
    expect(ContextMenu.listNavIds()).toEqual([]);

    const off3 = ContextMenu.addContextMenuPatch("dm-context", patch1);
    expect(ContextMenu.listNavIds()).toEqual(["dm-context"]);
    off3();
    expect(ContextMenu.listNavIds()).toEqual([]);
  });

  test("Commands.registerCommand isolates disposal and maps undefined channel_id/guild_id to null", () => {
    const host = createMockHost("commands-host");
    let capturedCtx: { channelId: string | null; guildId: string | null } | null = null;

    const offOne = Commands.registerCommand(
      {
        name: "one",
        description: "First",
        execute: () => "one-ok",
      },
      "plugin-one",
    );
    const offTwo = Commands.registerCommand(
      {
        name: "two",
        description: "Second",
        execute: (_args, ctx) => {
          capturedCtx = { channelId: ctx.channelId, guildId: ctx.guildId };
          return "two-ok";
        },
      },
      "plugin-two",
    );

    // Disposing "one" keeps "two" registered on the host.
    offOne();
    expect(host.state.commands.has("one")).toBe(false);
    expect(host.state.commands.has("two")).toBe(true);
    expect(host.runCommand("two").reply_text).toBe("two-ok");
    expect(capturedCtx).toEqual({ channelId: "200", guildId: "300" });

    // Invoke with undefined channel_id and guild_id (omitted in serialized JSON) -> must map to null, not "undefined".
    const rawEntry = host.state.commands.get("two")!;
    const rawResult = JSON.parse(
      rawEntry.fn(JSON.stringify({ command_name: "two", args_json: "{}" })),
    );
    expect(rawResult.reply_text).toBe("two-ok");
    expect(capturedCtx).toEqual({ channelId: null, guildId: null });

    offTwo();
    expect(host.state.commands.size).toBe(0);
    host.cleanup();
  });

  test("resetCompatApiState clears all slot, event, context menu, and command registries", () => {
    const host = createMockHost("reset-host");

    MessageDecorations.add("d1", () => ui.badge("D"));
    MessageAccessories.add("a1", () => ui.text("A"));
    Badges.add("b1", () => ui.badge("B"));
    UserArea.buttons.add("u1", () => ui.button("U"));
    let eventFired = false;
    MessageEvents.addPreSendListener(() => {
      eventFired = true;
    });
    MessageEvents.addPreEditListener(() => {
      eventFired = true;
    });
    ContextMenu.addContextMenuPatch("message", (items) => [...items, ui.text("M")]);
    const offCmd = Commands.registerCommand({ name: "persist", description: "Persist", execute: () => "ok" });

    resetCompatApiState();

    expect(MessageDecorations.list()).toEqual([]);
    expect(MessageAccessories.list()).toEqual([]);
    expect(Badges.list()).toEqual([]);
    expect(UserArea.buttons.list()).toEqual([]);
    expect(ContextMenu.listNavIds()).toEqual([]);
    expect(ContextMenu.build("message")).toEqual([]);

    MessageEvents.runPreSend("200", { content: "x" });
    MessageEvents.runPreEdit("200", "900", { content: "y" });
    expect(eventFired).toBe(false);

    // After reset, the old command disposer is stale and does not unregister a freshly registered command.
    Commands.registerCommand({ name: "persist", description: "Fresh", execute: () => "fresh" });
    offCmd();
    expect(host.runCommand("persist").reply_text).toBe("fresh");

    host.cleanup();
  });
});
