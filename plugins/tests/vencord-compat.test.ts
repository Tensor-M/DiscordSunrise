import { describe, expect, test } from "bun:test";
import { ui } from "@sunrise/sdk";
import {
  Badges,
  ChannelStore,
  ChatButtons,
  Commands,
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
  resetCompatStoreState,
  setSelectedContext,
} from "@sunrise/vencord-compat";
import { createMockHost } from "./mock-host.ts";

describe("@sunrise/vencord-compat", () => {
  test("maps Vencord stores, events, slots, commands, styles, and datastore onto host ABI", async () => {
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
      onBeforeMessageSend: (_channelId, message) => {
        message.content = message.content.replace("colour", "color");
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
    expect(await host.outgoing.send("colour")).toBe("color");
    expect(MessageDecorations.renderAll("900").length).toBe(1);
    expect(MessageAccessories.renderAll("900").length).toBe(1);
    expect(MessagePopover.list().length).toBe(1);

    const offPre = MessageEvents.addPreSendListener(async (channelId, m) => {
      if (m.content === `block in ${channelId}`) return { cancel: true };
    });
    expect(await host.outgoing.send("block in 200")).toBeNull();
    expect(await host.outgoing.send("ok")).toBe("ok");
    expect(await host.outgoing.send("block in 200", { editedId: "900" })).toBe("block in 200");
    offPre();
    expect(await host.outgoing.send("block in 200")).toBe("block in 200");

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
    expect(host.outgoing.listening).toBe(0);
    expect(MessageDecorations.list()).toEqual([]);
    expect(MessageAccessories.list()).toEqual([]);
    expect(MessagePopover.list()).toEqual([]);
    expect(ChatButtons.list()).toEqual([]);
    expect(HeaderBar.list()).toEqual([]);
    expect(Badges.list()).toEqual([]);
    expect(host.state.styles.size).toBe(0);
    host.cleanup();
  });

  test("cleans up on stop() and restores all registrations on remount", async () => {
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
      onBeforeMessageEdit: () => ({ cancel: true }),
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
      expect(await host.outgoing.send("hi")).toBe("hi");
      expect(await host.outgoing.send("hi", { editedId: "900" })).toBeNull();
      expect(UserArea.buttons.list().length).toBe(1);
      expect(UserArea.panels.list().length).toBe(1);
      expect(ServerList.list().length).toBe(1);

      plugin.stop();
      expect(cleanupCount).toBe(cycle);
      expect(stopCount).toBe(cycle);
      expect(host.state.styles.size).toBe(0);
      expect(host.state.commands.size).toBe(0);
      expect(host.outgoing.listening).toBe(0);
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
    const listener = (_channelId: string, id: string, m: { content: string }) => {
      if (m.content === "deny") return { cancel: true };
      m.content += ` ${id}`;
    };
    MessageEvents.addPreEditListener(listener);
    MessageEvents.addPreEditListener(listener);
    expect(host.outgoing.listening).toBe(1);
    expect(await host.outgoing.send("deny", { editedId: "900" })).toBeNull();
    expect(await host.outgoing.send("allow", { editedId: "900" })).toBe("allow 900");
    expect(await host.outgoing.send("deny")).toBe("deny");
    MessageEvents.removePreEditListener(listener);
    expect(host.outgoing.listening).toBe(0);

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
    expect(host.contextMenu.state.items.length).toBe(1);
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
      name: null,
      topic: null,
      position: 0,
      parent_id: null,
      nsfw: false,
      last_message_id: null,
      recipient_ids: ["200"],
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

  test("isolates shared send/edit callbacks, ignores stale disposers, and avoids poisoned entries", async () => {
    resetCompatStoreState();
    const host = createMockHost("vc-message-events-isolation");
    try {
      // Shared callback for both onBeforeMessageSend and onBeforeMessageEdit stays active on both hooks.
      const events: string[] = [];
      const sharedHook = (...args: any[]) => {
        if (args.length === 2) {
          const [channelId, message] = args as [string, { content: string }];
          events.push(`send:${channelId}:${message.content}`);
          message.content = `${message.content} [sent]`;
        } else {
          const [channelId, messageId, message] = args as [string, string, { content: string }];
          events.push(`edit:${channelId}:${messageId}:${message.content}`);
          message.content = `${message.content} [edited]`;
        }
      };

      const plugin = definePlugin({
        name: "SharedMessageHook",
        description: "Uses one callback for send and edit hooks",
        onBeforeMessageSend: sharedHook,
        onBeforeMessageEdit: sharedHook,
      });

      plugin.start();
      expect(host.outgoing.listening).toBe(2);
      expect(await host.outgoing.send("hello")).toBe("hello [sent]");
      expect(await host.outgoing.send("hello", { editedId: "900" })).toBe("hello [edited]");
      expect(events).toEqual(["send:200:hello", "edit:200:900:hello"]);

      // Removing pre-send leaves pre-edit intact.
      MessageEvents.removePreSendListener(sharedHook);
      expect(host.outgoing.listening).toBe(1);
      expect(await host.outgoing.send("plain")).toBe("plain");
      expect(await host.outgoing.send("plain", { editedId: "901" })).toBe("plain [edited]");

      plugin.stop();
      expect(host.outgoing.listening).toBe(0);

      // Re-registering a callback and invoking the stale disposer leaves the new listener active.
      const reRegListener = (_channelId: string, message: { content: string }) => {
        message.content = `${message.content}!`;
      };
      const staleOffSend = MessageEvents.addPreSendListener(reRegListener);
      const freshOffSend = MessageEvents.addPreSendListener(reRegListener);
      expect(host.outgoing.listening).toBe(1);

      staleOffSend();
      expect(host.outgoing.listening).toBe(1);
      expect(await host.outgoing.send("ping")).toBe("ping!");

      freshOffSend();
      expect(host.outgoing.listening).toBe(0);
      expect(await host.outgoing.send("ping")).toBe("ping");

      // Same token-guarded behavior for pre-edit listeners.
      const reRegEdit = (_channelId: string, _messageId: string, message: { content: string }) => {
        message.content = `${message.content}?`;
      };
      const staleOffEdit = MessageEvents.addPreEditListener(reRegEdit);
      const freshOffEdit = MessageEvents.addPreEditListener(reRegEdit);
      staleOffEdit();
      expect(host.outgoing.listening).toBe(1);
      expect(await host.outgoing.send("edit", { editedId: "902" })).toBe("edit?");
      freshOffEdit();
      expect(host.outgoing.listening).toBe(0);

      // A throwing underlying disposer still removes the map entry so no poisoned entry remains.
      const origOffSend = host.raw.messages.offSend;
      let shouldThrow = true;
      host.raw.messages.offSend = (id) => {
        origOffSend(id);
        if (shouldThrow) {
          shouldThrow = false;
          throw new Error("offSend failed");
        }
      };

      const poisonedCandidate = (_channelId: string, message: { content: string }) => {
        message.content = `ok:${message.content}`;
      };
      MessageEvents.addPreSendListener(poisonedCandidate);
      expect(() => MessageEvents.removePreSendListener(poisonedCandidate)).toThrow("offSend failed");
      // Second removal and re-registration succeed cleanly without re-invoking the failed disposer.
      expect(() => MessageEvents.removePreSendListener(poisonedCandidate)).not.toThrow();
      MessageEvents.addPreSendListener(poisonedCandidate);
      expect(await host.outgoing.send("msg")).toBe("ok:msg");
      MessageEvents.removePreSendListener(poisonedCandidate);
      expect(host.outgoing.listening).toBe(0);
    } finally {
      host.cleanup();
    }
  });
});
