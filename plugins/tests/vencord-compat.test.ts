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
  Gui,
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
  ReadStateStore,
  RelationshipStore,
  SelectedChannelStore,
  ServerList,
  Styles,
  TypingStore,
  UserArea,
  UserStore,
  VoiceStateStore,
  closeAllModals,
  closeModal,
  definePlugin,
  definePluginSettings,
  indexGuildId,
  indexMessage,
  indexUserId,
  makeDev,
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
    expect(host.state.commands.size).toBe(0);
    expect(ContextMenu.build("message")).toEqual([]);
    expect(MessageDecorations.list()).toEqual([]);
    expect(MessageAccessories.list()).toEqual([]);
    expect(MessagePopover.list()).toEqual([]);
    expect(ChatButtons.list()).toEqual([]);
    expect(HeaderBar.list()).toEqual([]);
    expect(Badges.list()).toEqual([]);
    expect(host.state.styles.size).toBe(0);
    expect(MessageEvents.runPreSend("200", { content: "block" })).toBe(true);
    host.cleanup();
  });

  test("cleans up on stop() and restores all registrations on remount", () => {
    resetCompatStoreState();
    const host = createMockHost("vc-remount-test");
    let startCount = 0;
    let cleanupCount = 0;
    let stopCount = 0;

    const plugin = definePlugin({
      name: "CompatRemount",
      description: "Verifies stop() teardown and stop()->start() remount",
      authors: [makeDev("Tester", "42"), "PlainAuthor"],
      managedStyle: ".compat-remount { color: red; }",
      commands: [
        {
          name: "noop",
          description: "Returns void",
          options: [
            { name: "flag", description: "Bool", type: 5, required: true },
            { name: "who", description: "User", type: 6 },
            { name: "chan", description: "Channel", type: 7 },
            { name: "role", description: "Role", type: 8 },
            { name: "ratio", description: "Number", type: 10 },
            { name: "text", description: "String", type: 3 },
            { name: "typed", description: "Explicit", type: "String" },
          ],
          execute: () => {},
        },
      ],
      contextMenus: {
        user: (items) => [...items, ui.text("UserAction")],
      },
      renderUserAreaButton: () => ui.button("UABtn"),
      renderUserAreaPanel: () => ui.text("UAPanel"),
      renderServerListItem: () => ui.badge("Srv"),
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

    for (let cycle = 1; cycle <= 2; cycle += 1) {
      plugin.start();
      expect(startCount).toBe(cycle);
      expect(host.state.styles.has("compat-remount.managed")).toBe(true);
      expect(host.state.commands.has("noop")).toBe(true);
      expect(host.runCommand("noop").reply_text).toBeNull();
      expect(ContextMenu.build("user").length).toBe(1);
      expect(UserArea.buttons.list().length).toBe(1);
      expect(UserArea.panels.list().length).toBe(1);
      expect(ServerList.list().length).toBe(1);

      plugin.stop();
      expect(cleanupCount).toBe(cycle);
      expect(stopCount).toBe(cycle);
      expect(host.state.styles.size).toBe(0);
      expect(host.state.commands.size).toBe(0);
      expect(ContextMenu.build("user")).toEqual([]);
      expect(UserArea.buttons.list()).toEqual([]);
      expect(UserArea.panels.list()).toEqual([]);
      expect(ServerList.list()).toEqual([]);
    }

    host.cleanup();
  });

  test("covers vencord-compat helpers across apis, stores, and devs", async () => {
    resetCompatStoreState();
    const host = createMockHost("vc-helpers-test");

    // Devs helper
    expect(makeDev("Alice", 123n)).toEqual({ name: "Alice", id: 123n });
    expect(makeDev("Bob", "456")).toEqual({ name: "Bob", id: 456n });

    // PreEdit listeners
    const offEdit = MessageEvents.addPreEditListener((_ch, _id, m) => {
      if (m.content === "deny") return { cancel: true };
    });
    expect(MessageEvents.runPreEdit("200", "900", { content: "deny" })).toBe(false);
    expect(MessageEvents.runPreEdit("200", "900", { content: "allow" })).toBe(true);
    offEdit();
    expect(MessageEvents.runPreEdit("200", "900", { content: "deny" })).toBe(true);

    // Slot registry with targetId + remove()
    const offTarget = MessageDecorations.add("targeted", () => ui.badge("T"), { targetId: "900" });
    expect(host.state.mountedTargets.has("message.time:900")).toBe(true);
    MessageDecorations.remove("targeted");
    expect(MessageDecorations.list()).toEqual([]);
    expect(host.state.mountedTargets.has("message.time:900")).toBe(false);
    offTarget();

    // Gui helpers + closeModal
    const offPre = Gui.prepend("#a", ui.text("p"), "r-pre");
    const offApp = Gui.append("#a", ui.text("a"), "r-app");
    const offRep = Gui.replaceChildren("#a", ui.text("r"), "r-rep");
    const offRem = Gui.removeChildren("#a", "r-rem");
    const offHide = Gui.hide("#a", "r-hide");
    expect(host.state.guiRules.size).toBe(5);
    Gui.removeRule("r-pre");
    offPre();
    offApp();
    offRep();
    offRem();
    offHide();
    expect(host.state.guiRules.size).toBe(0);

    Gui.registerSvgAsset("icons/vc.svg", "<svg/>");
    expect(host.state.svgAssets.has("icons/vc.svg")).toBe(true);
    const offBtn = Gui.addChatbarButton({ id: "vc-btn", tooltip: "VC" });
    expect(host.state.chatbarButtons.has("vc-btn")).toBe(true);
    offBtn();
    expect(host.state.chatbarButtons.size).toBe(0);
    Gui.addContextMenuItem({ id: "cm-1", label: "Item" });
    expect(host.state.contextMenuItems.length).toBe(1);
    Gui.registerSettingsSection({ id: "sec-1", title: "Sec", tree: ui.text("body") });
    expect(host.state.settingsSections.length).toBe(1);
    Gui.openModal({ id: "m1", title: "M1", body: ui.text("b") });
    expect(host.state.modals.has("m1")).toBe(true);
    closeModal("m1");
    expect(host.state.modals.has("m1")).toBe(false);
    Gui.openModal({ id: "m2", title: "M2", body: ui.text("b") });
    Gui.closeModal("m2");
    expect(host.state.modals.size).toBe(0);

    // Forms helpers
    expect(Forms.FormTitle("T")).toBeDefined();
    expect(Forms.FormText("t")).toBeDefined();
    expect(Forms.FormDivider()).toBeDefined();
    expect(Forms.FormCheckbox({ checked: true, label: "C" })).toBeDefined();
    expect(Forms.FormRadio({ selected: true, value: "v", label: "R" })).toBeDefined();
    expect(Forms.FormSlider({ value: 50, min: 0, max: 100 })).toBeDefined();
    expect(Forms.FormTextInput({ value: "x" })).toBeDefined();
    expect(Forms.FormTabs({ tabs: [{ id: "a", label: "A" }], activeId: "a" })).toBeDefined();
    expect(Forms.FormProgress(0.5)).toBeDefined();
    expect(Forms.FormSpinner(16)).toBeDefined();
    expect(Forms.FormMarkdown("**hi**")).toBeDefined();

    // Commands.unregisterAll, Styles, DataStore, Notices, MessageUpdater
    Commands.registerCommand({ name: "tmp", description: "Temp", execute: () => "ok" });
    expect(host.state.commands.has("tmp")).toBe(true);
    Commands.unregisterAll();
    expect(host.state.commands.size).toBe(0);

    Styles.enableStyle("s1", ".a {}");
    Styles.toggleStyle("s1", false);
    expect(host.state.styles.get("s1")?.enabled).toBe(false);
    Styles.disableStyle("s1");
    expect(host.state.styles.has("s1")).toBe(false);

    await DataStore.set("k1", 1);
    expect(await DataStore.keys("k")).toEqual(["k1"]);
    await DataStore.del("k1");
    expect(await DataStore.get("k1")).toBeNull();
    Notices.popNotice();

    // Stores coverage
    host.state.users.set("100000000000000001", {
      id: "100000000000000001",
      username: "self",
      discriminator: "0",
      global_name: null,
      avatar: null,
      bot: false,
      public_flags: 0,
    });
    host.state.users.set("200", {
      id: "200",
      username: "other",
      discriminator: "0",
      global_name: null,
      avatar: null,
      bot: false,
      public_flags: 0,
    });
    indexUserId("200");
    expect(UserStore.getUser("200")?.username).toBe("other");
    expect(Object.keys(UserStore.getUsers()).sort()).toEqual(["100000000000000001", "200"]);

    host.state.guilds.set("300", {
      id: "300",
      name: "G",
      icon: null,
      owner_id: "100000000000000001",
      member_count: 2,
      features: [],
      roles: {
        "10": { id: "10", guild_id: "300", name: "Admin", color: 1, position: 1, permissions: "8", hoist: false },
      },
      hydration: "Full",
    });
    indexGuildId("300");
    expect(Object.keys(GuildStore.getGuilds())).toEqual(["300"]);
    expect(Object.keys(GuildStore.getRoles("300"))).toEqual(["10"]);
    expect(GuildStore.getRole("300", "10")?.name).toBe("Admin");
    expect(GuildStore.getRole("999", "10")).toBeNull();

    host.state.channels.set("dm1", {
      id: "dm1",
      guild_id: null,
      channel_type: 1,
      name: "200",
      topic: null,
      position: 0,
      parent_id: null,
      nsfw: false,
      last_message_id: null,
    });
    const dmMsg = {
      id: "m1",
      channel_id: "dm1",
      guild_id: null,
      author_id: "200",
      content: "v1",
      timestamp: "2026-12-20T00:00:00Z",
      edited_timestamp: null,
      message_type: 0,
      referenced_message_id: null,
      attachments_json: "[]",
      embeds_json: "[]",
      deleted: false,
      received_at_ms: 1,
    };
    host.state.messages.set("m1", dmMsg);
    indexMessage(dmMsg);
    indexMessage({ ...dmMsg, content: "v2" });
    expect(ChannelStore.getDMFromUserId("200")?.id).toBe("dm1");
    expect(ChannelStore.getDMFromUserId("999")).toBeNull();
    expect(MessageStore.getMessages("dm1")[0]?.content).toBe("v2");
    expect(MessageStore.isDeleted("m1")).toBe(false);
    expect(MessageStore.getEdits("m1")).toEqual([]);
    MessageUpdater.updateMessage("dm1", "m1");
    MessageUpdater.updateMessage("dm1", "missing");
    expect(host.state.replays.length).toBe(1);

    host.state.members.set("300:100000000000000001", {
      guild_id: "300",
      user_id: "100000000000000001",
      nick: "Me",
      avatar: null,
      roles: ["10"],
      joined_at: null,
      communication_disabled_until: null,
    });
    expect(GuildMemberStore.getMember("300", "100000000000000001")?.nick).toBe("Me");
    expect(GuildMemberStore.getSelfMember("300")?.nick).toBe("Me");

    host.state.voiceStates.set("200", {
      guild_id: "300",
      channel_id: "vc1",
      user_id: "200",
      session_id: "s",
      deaf: false,
      mute: false,
      self_deaf: false,
      self_mute: false,
      self_stream: false,
      self_video: false,
    });
    expect(VoiceStateStore.getVoiceStateForUser("200")?.channel_id).toBe("vc1");
    expect(VoiceStateStore.getVoiceState("300", "200")?.channel_id).toBe("vc1");

    host.state.presences.set("200", {
      user_id: "200",
      guild_id: "300",
      status: "dnd",
      desktop_status: null,
      mobile_status: null,
      web_status: "dnd",
      activities: [{ name: "Game", activity_type: 0, details: null, state: null, start_ms: null, end_ms: null }],
    });
    expect(PresenceStore.getPresence("200")?.status).toBe("dnd");
    expect(PresenceStore.getStatus("200")).toBe("dnd");
    expect(PresenceStore.getStatus("missing")).toBe("offline");
    expect(PresenceStore.getActivities("200").length).toBe(1);

    host.state.relationships.push(
      { id: "200", user_id: "200", relationship_type: 1, nickname: null },
      { id: "201", user_id: "201", relationship_type: 2, nickname: null },
    );
    expect(RelationshipStore.getRelationships().length).toBe(2);
    expect(RelationshipStore.isBlocked("201")).toBe(true);
    expect(RelationshipStore.getFriendIDs()).toEqual(["200"]);

    setSelectedContext("300", "dm1");
    expect(SelectedChannelStore.getCurrentlySelectedChannelId()).toBe("dm1");
    expect(SelectedChannelStore.getGuildId()).toBe("300");

    host.state.readStates.set("dm1", { channel_id: "dm1", last_message_id: "m1", mention_count: 3, last_pin_timestamp: null });
    expect(ReadStateStore.getReadState("dm1")?.mention_count).toBe(3);
    expect(ReadStateStore.getMentionCount("dm1")).toBe(3);
    expect(ReadStateStore.getMentionCount("missing")).toBe(0);

    host.state.typing.set("dm1", [{ channel_id: "dm1", user_id: "200", timestamp_ms: 1 }]);
    expect(TypingStore.getTypingUsers("dm1").length).toBe(1);
    expect(TypingStore.isTyping("dm1", "200")).toBe(true);
    expect(TypingStore.isTyping("dm1", "999")).toBe(false);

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
