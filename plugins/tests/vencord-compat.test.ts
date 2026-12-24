import { describe, expect, test } from "bun:test";
import { setSunriseHost, toSnowflake, ui, type GuildRecord, type MemberRecord, type MessageRecord } from "@sunrise/sdk";
import {
  ChannelStore,
  ContextMenu,
  DataStore,
  Devs,
  Forms,
  GuildMemberStore,
  GuildStore,
  MAX_CACHED_CHANNELS,
  MAX_KNOWN_GUILDS,
  MAX_KNOWN_USERS,
  MAX_MESSAGES_PER_CHANNEL,
  MessageAccessories,
  MessageDecorations,
  MessageEvents,
  MessagePopover,
  MessageStore,
  Notices,
  OptionType,
  PermissionStore,
  PresenceStore,
  ReadStateStore,
  RelationshipStore,
  SelectedChannelStore,
  SelectedGuildStore,
  Styles,
  TypingStore,
  UserStore,
  VoiceStateStore,
  closeAllModals,
  definePlugin,
  definePluginSettings,
  indexGuildId,
  indexMessage,
  indexUserId,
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

  test("toSnowflake returns empty string for null and undefined", () => {
    expect(toSnowflake(null)).toBe("");
    expect(toSnowflake(undefined)).toBe("");
    expect(toSnowflake("123456")).toBe("123456");
    expect(toSnowflake(789)).toBe("789");
    expect(toSnowflake(987654321012345678n)).toBe("987654321012345678");
  });

  test("returns safe fallbacks across all stores when host bridge is absent", () => {
    resetCompatStoreState();
    setSunriseHost(null);

    expect(UserStore.getCurrentUser()).toBeNull();
    expect(UserStore.getUser("1")).toBeNull();
    expect(UserStore.getUsers()).toEqual({});

    expect(GuildStore.getGuild("1")).toBeNull();
    expect(GuildStore.getGuilds()).toEqual({});
    expect(GuildStore.getRoles("1")).toEqual({});
    expect(GuildStore.getRole("1", "10")).toBeNull();

    expect(ChannelStore.getChannel("1")).toBeNull();
    expect(ChannelStore.getDMFromUserId("1")).toBeNull();

    expect(GuildMemberStore.getMember("1", "2")).toBeNull();
    expect(GuildMemberStore.getNick("1", "2")).toBeNull();
    expect(GuildMemberStore.getSelfMember("1")).toBeNull();
    expect(GuildMemberStore.getMemberHighestRole("1", "2")).toBeNull();

    expect(MessageStore.getMessage("1", "2")).toBeNull();
    expect(MessageStore.getMessages("1")).toEqual([]);
    expect(MessageStore.isDeleted("2")).toBe(false);
    expect(MessageStore.getEdits("2")).toEqual([]);

    expect(VoiceStateStore.getVoiceStateForUser("1")).toBeNull();
    expect(VoiceStateStore.getVoiceState("1", "2")).toBeNull();
    expect(VoiceStateStore.isInChannel("1", "2")).toBe(false);

    expect(PresenceStore.getPresence("1")).toBeNull();
    expect(PresenceStore.getStatus("1")).toBe("offline");
    expect(PresenceStore.getClientStatus("1")).toEqual({});
    expect(PresenceStore.getActivities("1")).toEqual([]);

    expect(RelationshipStore.getRelationships()).toEqual([]);
    expect(RelationshipStore.getRelationshipType("1")).toBe(0);
    expect(RelationshipStore.isFriend("1")).toBe(false);
    expect(RelationshipStore.isBlocked("1")).toBe(false);
    expect(RelationshipStore.getFriendIDs()).toEqual([]);

    expect(SelectedChannelStore.getChannelId()).toBeNull();
    expect(SelectedChannelStore.getCurrentlySelectedChannelId()).toBeNull();
    expect(SelectedChannelStore.getGuildId()).toBeNull();
    expect(SelectedChannelStore.getVoiceChannelId()).toBeNull();

    expect(SelectedGuildStore.getGuildId()).toBeNull();
    expect(SelectedGuildStore.getLastSelectedGuildId()).toBeNull();

    expect(ReadStateStore.getReadState("1")).toBeNull();
    expect(ReadStateStore.getMentionCount("1")).toBe(0);

    expect(TypingStore.getTypingUsers("1")).toEqual([]);
    expect(TypingStore.isTyping("1", "2")).toBe(false);

    expect(PermissionStore.computePermissions("1")).toBe(0n);
    expect(PermissionStore.can(1n << 11n, "1")).toBe(false);
  });

  test("rejects nullish and empty IDs and guards partial guild/member/presence records", () => {
    resetCompatStoreState();
    const host = createMockHost("vc-compat-guards");
    try {
      host.state.users.set("u1", {
        id: "u1",
        username: "alice",
        discriminator: "0",
        global_name: null,
        avatar: null,
        bot: false,
        public_flags: 0,
      });
      host.state.guilds.set("g-partial", {
        id: "g-partial",
        name: "Partial Guild",
        icon: null,
        owner_id: "u-owner",
        member_count: 1,
        features: [],
        roles: null as unknown as Record<string, any>,
        hydration: "Partial",
      });
      host.state.guilds.set("g-roles", {
        id: "g-roles",
        name: "Roles Guild",
        icon: null,
        owner_id: "u-owner",
        member_count: 2,
        features: [],
        roles: {
          r1: { id: "r1", guild_id: "g-roles", name: "Low", color: 0, position: 1, permissions: 1, hoist: false },
          r2: { id: "r2", guild_id: "g-roles", name: "High", color: 0, position: 10, permissions: "2", hoist: false },
        },
        hydration: "Full",
      });
      host.state.members.set("g-partial:u1", {
        guild_id: "g-partial",
        user_id: "u1",
        nick: null,
        avatar: null,
        roles: null as unknown as string[],
        joined_at: null,
        communication_disabled_until: null,
      });
      host.state.members.set("g-roles:u1", {
        guild_id: "g-roles",
        user_id: "u1",
        nick: null,
        avatar: null,
        roles: [null as unknown as string, "missing-role", "r1", "r2"],
        joined_at: null,
        communication_disabled_until: null,
      });
      host.state.presences.set("u1", {
        user_id: "u1",
        guild_id: null,
        status: "dnd",
        desktop_status: null,
        mobile_status: null,
        web_status: "dnd",
        embedded_status: "online",
        vr_status: "idle",
        activities: null as unknown as any[],
      });

      // Nullish and empty IDs return safe fallbacks
      expect(UserStore.getUser(null)).toBeNull();
      expect(UserStore.getUser(undefined)).toBeNull();
      expect(UserStore.getUser("   ")).toBeNull();
      expect(GuildStore.getGuild("")).toBeNull();
      expect(GuildStore.getRoles(null)).toEqual({});
      expect(GuildStore.getRole("g-partial", "r1")).toBeNull();
      expect(GuildStore.getRole(null, "r1")).toBeNull();
      expect(ChannelStore.getChannel(undefined)).toBeNull();
      expect(ChannelStore.getDMFromUserId("")).toBeNull();
      expect(GuildMemberStore.getMember("", "u1")).toBeNull();
      expect(GuildMemberStore.getNick("g-partial", "")).toBeNull();
      expect(GuildMemberStore.getSelfMember(null)).toBeNull();
      expect(GuildMemberStore.getMemberHighestRole(null, "u1")).toBeNull();
      expect(MessageStore.getMessage("c1", null)).toBeNull();
      expect(MessageStore.getMessages("")).toEqual([]);
      expect(MessageStore.isDeleted(undefined)).toBe(false);
      expect(MessageStore.getEdits(null)).toEqual([]);
      expect(VoiceStateStore.getVoiceStateForUser("")).toBeNull();
      expect(VoiceStateStore.getVoiceState("g1", null)).toBeNull();
      expect(VoiceStateStore.isInChannel("u1", null)).toBe(false);
      expect(PresenceStore.getPresence(undefined)).toBeNull();
      expect(PresenceStore.getStatus(null)).toBe("offline");
      expect(PresenceStore.getClientStatus("")).toEqual({});
      expect(PresenceStore.getActivities(undefined)).toEqual([]);
      expect(RelationshipStore.getRelationshipType(null)).toBe(0);
      expect(ReadStateStore.getReadState("")).toBeNull();
      expect(ReadStateStore.getMentionCount(null)).toBe(0);
      expect(TypingStore.getTypingUsers(undefined)).toEqual([]);
      expect(TypingStore.isTyping("c1", null)).toBe(false);

      // Partial records do not throw
      expect(GuildStore.getRoles("g-partial")).toEqual({});
      expect(GuildMemberStore.getMemberHighestRole("g-partial", "u1")).toBeNull();
      expect(GuildMemberStore.getMemberHighestRole("g-roles", "u1")?.id).toBe("r2");
      expect(PresenceStore.getActivities("u1")).toEqual([]);
      expect(PresenceStore.getClientStatus("u1")).toEqual({
        web: "dnd",
        embedded: "online",
        vr: "idle",
      });

      // indexMessage with undefined guild_id does not pollute knownGuildIds
      const dmMsg = {
        id: "m-dm",
        channel_id: "dm-1",
        guild_id: undefined as unknown as null,
        author_id: "u1",
        content: "dm",
        timestamp: "2026-12-20T00:00:00Z",
        edited_timestamp: null,
        message_type: 0,
        referenced_message_id: null,
        attachments_json: "[]",
        embeds_json: "[]",
        deleted: false,
        received_at_ms: 1,
      };
      host.state.guilds.set("undefined", {
        id: "undefined",
        name: "Should Never Appear",
        icon: null,
        owner_id: "u1",
        member_count: 1,
        features: [],
        roles: {},
        hydration: "Full",
      });
      indexMessage(dmMsg);
      indexMessage(null as unknown as MessageRecord);
      indexMessage({ ...dmMsg, channel_id: "" });
      indexGuildId(null);
      indexGuildId("");
      indexUserId(undefined);
      indexUserId("   ");

      expect(GuildStore.getGuilds()).toEqual({});
      expect(Object.keys(UserStore.getUsers())).toContain("u1");
    } finally {
      host.cleanup();
    }
  });

  test("isolates MessageStore.getMessages and enforces cache eviction bounds", () => {
    resetCompatStoreState();
    const host = createMockHost("vc-compat-cache");
    try {
      const makeMsg = (id: string, ch: string, author = "u1", guild: string | null = "g1"): MessageRecord => ({
        id,
        channel_id: ch,
        guild_id: guild,
        author_id: author,
        content: `msg-${id}`,
        timestamp: "2026-12-20T00:00:00Z",
        edited_timestamp: null,
        message_type: 0,
        referenced_message_id: null,
        attachments_json: "[]",
        embeds_json: "[]",
        deleted: false,
        received_at_ms: 1,
      });

      // Shallow copy isolation & in-place update
      indexMessage(makeMsg("m1", "c1"));
      indexMessage({ ...makeMsg("m1", "c1"), content: "updated" });
      const copy = MessageStore.getMessages("c1");
      expect(copy.length).toBe(1);
      expect(copy[0].content).toBe("updated");
      copy.push(makeMsg("injected", "c1"));
      expect(MessageStore.getMessages("c1").length).toBe(1);

      // Per-channel message eviction
      for (let i = 0; i < MAX_MESSAGES_PER_CHANNEL + 5; i++) {
        indexMessage(makeMsg(`cap-${i}`, "c-cap"));
      }
      const capped = MessageStore.getMessages("c-cap");
      expect(capped.length).toBe(MAX_MESSAGES_PER_CHANNEL);
      expect(capped[0].id).toBe("cap-5");
      expect(capped.at(-1)?.id).toBe(`cap-${MAX_MESSAGES_PER_CHANNEL + 4}`);

      // Tracked channel eviction
      resetCompatStoreState();
      for (let i = 0; i < MAX_CACHED_CHANNELS + 3; i++) {
        indexMessage(makeMsg(`m-${i}`, `ch-${i}`));
      }
      expect(MessageStore.getMessages("ch-0")).toEqual([]);
      expect(MessageStore.getMessages("ch-2")).toEqual([]);
      expect(MessageStore.getMessages("ch-3").length).toBe(1);
      expect(MessageStore.getMessages(`ch-${MAX_CACHED_CHANNELS + 2}`).length).toBe(1);

      // knownGuildIds eviction
      resetCompatStoreState();
      for (let i = 0; i < MAX_KNOWN_GUILDS + 2; i++) {
        const id = `g-${i}`;
        host.state.guilds.set(id, {
          id,
          name: id,
          icon: null,
          owner_id: "u1",
          member_count: 1,
          features: [],
          roles: {},
          hydration: "Full",
        });
        indexGuildId(id);
      }
      const guilds = GuildStore.getGuilds();
      expect(Object.keys(guilds).length).toBe(MAX_KNOWN_GUILDS);
      expect(guilds["g-0"]).toBeUndefined();
      expect(guilds["g-1"]).toBeUndefined();
      expect(guilds["g-2"]).toBeDefined();

      // knownUserIds eviction
      resetCompatStoreState();
      host.state.currentUserId = null;
      for (let i = 0; i < MAX_KNOWN_USERS + 2; i++) {
        const id = `u-${i}`;
        host.state.users.set(id, {
          id,
          username: id,
          discriminator: "0",
          global_name: null,
          avatar: null,
          bot: false,
          public_flags: 0,
        });
        indexUserId(id);
      }
      const users = UserStore.getUsers();
      expect(Object.keys(users).length).toBe(MAX_KNOWN_USERS);
      expect(users["u-0"]).toBeUndefined();
      expect(users["u-1"]).toBeUndefined();
      expect(users["u-2"]).toBeDefined();
    } finally {
      host.cleanup();
    }
  });

  test("covers hydrated reads across all remaining store shims", () => {
    resetCompatStoreState();
    const host = createMockHost("vc-compat-full");
    try {
      host.state.currentUserId = "u-self";
      host.state.users.set("u-self", {
        id: "u-self",
        username: "self",
        discriminator: "0",
        global_name: null,
        avatar: null,
        bot: false,
        public_flags: 0,
      });
      host.state.guilds.set("g1", {
        id: "g1",
        name: "Guild 1",
        icon: null,
        owner_id: "u-self",
        member_count: 5,
        features: [],
        roles: {
          r1: { id: "r1", guild_id: "g1", name: "Admin", color: 1, position: 2, permissions: "8", hoist: true },
        },
        hydration: "Full",
      });
      host.state.channels.set("dm-ch", {
        id: "dm-ch",
        guild_id: null,
        channel_type: 1,
        name: "u-friend",
        topic: null,
        position: null,
        parent_id: null,
        nsfw: false,
        last_message_id: null,
        recipient_ids: ["u-friend"],
      });
      host.state.members.set("g1:u-self", {
        guild_id: "g1",
        user_id: "u-self",
        nick: "SelfNick",
        avatar: null,
        roles: ["r1"],
        joined_at: null,
        communication_disabled_until: null,
      });
      host.state.deletedMessages.add("m-del");
      host.state.messageEdits.set("m-ed", [
        { edited_at: "2026-12-20T00:01:00Z", previous_content: "old", new_content: "new" },
      ]);
      host.state.voiceStates.set("u-self", {
        guild_id: "g1",
        channel_id: "vc-1",
        user_id: "u-self",
        session_id: "s",
        deaf: false,
        mute: false,
        self_deaf: false,
        self_mute: false,
        self_stream: false,
        self_video: false,
      });
      host.state.presences.set("u-self", {
        user_id: "u-self",
        guild_id: "g1",
        status: "idle",
        desktop_status: "idle",
        mobile_status: null,
        web_status: null,
        embedded_status: null,
        vr_status: null,
        activities: [{ name: "Coding", activity_type: 0, details: null, state: null, start_ms: null, end_ms: null }],
      });
      host.state.relationships.push(
        { id: "rel-1", relationship_type: 1, nickname: null, user_id: "u-friend" },
        { id: "rel-2", relationship_type: 2, nickname: null, user_id: "u-blocked" },
      );
      host.state.readStates.set("c1", { channel_id: "c1", last_message_id: "m1", mention_count: 3 });
      host.state.typing.set("c1", [{ channel_id: "c1", user_id: "u-friend", timestamp_ms: 100 }]);

      indexMessage({
        id: "m-dm-1",
        channel_id: "dm-ch",
        guild_id: null,
        author_id: "u-friend",
        content: "hey",
        timestamp: "2026-12-20T00:00:00Z",
        edited_timestamp: null,
        message_type: 0,
        referenced_message_id: null,
        attachments_json: "[]",
        embeds_json: "[]",
        deleted: false,
        received_at_ms: 1,
      });

      expect(UserStore.getUser("u-self")?.username).toBe("self");
      expect(GuildStore.getRoles("g1").r1?.name).toBe("Admin");
      expect(GuildStore.getRole("g1", "r1")?.name).toBe("Admin");
      expect(GuildStore.getRole("g1", "missing")).toBeNull();
      expect(ChannelStore.getDMFromUserId("u-friend")?.id).toBe("dm-ch");
      expect(ChannelStore.getDMFromUserId("u-none")).toBeNull();
      expect(GuildMemberStore.getMember("g1", "u-self")?.nick).toBe("SelfNick");
      expect(GuildMemberStore.getSelfMember("g1")?.nick).toBe("SelfNick");
      expect(MessageStore.isDeleted("m-del")).toBe(true);
      expect(MessageStore.getEdits("m-ed")).toHaveLength(1);
      expect(VoiceStateStore.getVoiceStateForUser("u-self")?.channel_id).toBe("vc-1");
      expect(VoiceStateStore.getVoiceState("g1", "u-self")?.channel_id).toBe("vc-1");
      expect(PresenceStore.getPresence("u-self")?.status).toBe("idle");
      expect(PresenceStore.getStatus("u-self")).toBe("idle");
      expect(PresenceStore.getActivities("u-self")).toHaveLength(1);
      expect(RelationshipStore.getRelationships()).toHaveLength(2);
      expect(RelationshipStore.isBlocked("u-blocked")).toBe(true);
      expect(RelationshipStore.getFriendIDs()).toEqual(["u-friend"]);
      expect(ReadStateStore.getReadState("c1")?.mention_count).toBe(3);
      expect(ReadStateStore.getMentionCount("c1")).toBe(3);
      expect(TypingStore.getTypingUsers("c1")).toHaveLength(1);
      expect(TypingStore.isTyping("c1", "u-friend")).toBe(true);
      expect(TypingStore.isTyping("c1", "u-other")).toBe(false);

      setSelectedContext("g1", "c1");
      expect(SelectedChannelStore.getCurrentlySelectedChannelId()).toBe("c1");
      expect(SelectedChannelStore.getGuildId()).toBe("g1");
      expect(SelectedGuildStore.getGuildId()).toBe("g1");
      expect(SelectedGuildStore.getLastSelectedGuildId()).toBe("g1");

      // Navigating to DMs (null guild) retains lastSelectedGuildId
      setSelectedContext(null, "dm-ch");
      expect(SelectedGuildStore.getGuildId()).toBeNull();
      expect(SelectedGuildStore.getLastSelectedGuildId()).toBe("g1");

      host.state.currentUserId = null;
      expect(GuildMemberStore.getSelfMember("g1")).toBeNull();
      expect(SelectedChannelStore.getVoiceChannelId()).toBeNull();
    } finally {
      host.cleanup();
    }
  });

  test("computes permissions in PermissionStore for owners, admins, numeric/string roles, and missing data", () => {
    resetCompatStoreState();
    const host = createMockHost("vc-compat-perms");
    try {
      const SEND_MESSAGES = 1n << 11n;
      const MANAGE_MESSAGES = 1n << 13n;
      const VIEW_CHANNEL = 1n << 10n;
      const KICK_MEMBERS = 1n << 1n;

      const guild: GuildRecord = {
        id: "g1",
        name: "Perm Guild",
        icon: null,
        owner_id: "u-owner",
        member_count: 3,
        features: [],
        roles: {
          g1: { id: "g1", guild_id: "g1", name: "@everyone", color: 0, position: 0, permissions: Number(VIEW_CHANNEL), hoist: false },
          "r-send": { id: "r-send", guild_id: "g1", name: "Sender", color: 0, position: 1, permissions: String(SEND_MESSAGES), hoist: false },
          "r-admin": { id: "r-admin", guild_id: "g1", name: "Admin", color: 0, position: 2, permissions: "8", hoist: false },
          "r-bad": { id: "r-bad", guild_id: "g1", name: "Bad", color: 0, position: 1, permissions: "not-a-number", hoist: false },
        },
        hydration: "Full",
      };
      host.state.guilds.set("g1", guild);
      host.state.channels.set("c1", {
        id: "c1",
        guild_id: "g1",
        channel_type: 0,
        name: "general",
        topic: null,
        position: 0,
        parent_id: null,
        nsfw: false,
        last_message_id: null,
        recipient_ids: [],
      });
      host.state.members.set("g1:u-member", {
        guild_id: "g1",
        user_id: "u-member",
        nick: null,
        avatar: null,
        roles: ["r-send", "r-bad"],
        joined_at: null,
        communication_disabled_until: null,
      });
      host.state.members.set("g1:u-admin", {
        guild_id: "g1",
        user_id: "u-admin",
        nick: null,
        avatar: null,
        roles: ["r-admin"],
        joined_at: null,
        communication_disabled_until: null,
      });

      // Owner gets all permissions even without a member record
      host.state.currentUserId = "u-owner";
      expect(PermissionStore.can(MANAGE_MESSAGES, guild)).toBe(true);
      expect(PermissionStore.can(KICK_MEMBERS, "g1")).toBe(true);
      expect(PermissionStore.can(SEND_MESSAGES, "c1")).toBe(true);

      // Regular member combines @everyone (numeric) + assigned role (decimal string)
      host.state.currentUserId = "u-member";
      const memberPerms = PermissionStore.computePermissions({ guildId: "g1" });
      expect(memberPerms).toBe(VIEW_CHANNEL | SEND_MESSAGES);
      expect(PermissionStore.can(VIEW_CHANNEL | SEND_MESSAGES, { channelId: "c1" })).toBe(true);
      expect(PermissionStore.can(MANAGE_MESSAGES, { channel: host.state.channels.get("c1")! })).toBe(false);
      expect(PermissionStore.can(SEND_MESSAGES, host.state.channels.get("c1")!)).toBe(true);

      // Administrator role grants all permissions
      expect(PermissionStore.can(KICK_MEMBERS, { guild, userId: "u-admin" })).toBe(true);
      expect(PermissionStore.can(KICK_MEMBERS, "g1", { id: "u-admin" } as any)).toBe(true);

      // Missing member, guild, user, or invalid permission returns 0n / false
      expect(PermissionStore.computePermissions("g1", "u-unknown")).toBe(0n);
      expect(PermissionStore.computePermissions("missing-guild")).toBe(0n);
      expect(PermissionStore.computePermissions(null)).toBe(0n);
      expect(PermissionStore.can(0n, "g1")).toBe(false);
      expect(PermissionStore.can(-1, "g1")).toBe(false);
      expect(PermissionStore.can("invalid", "g1")).toBe(false);
      expect(PermissionStore.can(null, "g1")).toBe(false);

      host.state.currentUserId = null;
      expect(PermissionStore.computePermissions("g1")).toBe(0n);
    } finally {
      host.cleanup();
    }
  });

  test("notifies store change listeners on updates and clears them in resetCompatStoreState", () => {
    resetCompatStoreState();

    let selectedGuildCalls = 0;
    let selectedChannelCalls = 0;
    let messageCalls = 0;
    let guildCalls = 0;
    let userCalls = 0;

    const onSelectedGuild = () => {
      selectedGuildCalls += 1;
    };
    const onSelectedChannel = () => {
      selectedChannelCalls += 1;
    };
    const onMessage = () => {
      messageCalls += 1;
    };
    const onGuild = () => {
      guildCalls += 1;
    };
    const onUser = () => {
      userCalls += 1;
    };

    SelectedGuildStore.addChangeListener(onSelectedGuild);
    SelectedChannelStore.addChangeListener(onSelectedChannel);
    MessageStore.addChangeListener(onMessage);
    GuildStore.addChangeListener(onGuild);
    UserStore.addChangeListener(onUser);

    // Every store shim exposes addChangeListener & removeChangeListener
    const allStores = [
      UserStore,
      GuildStore,
      ChannelStore,
      GuildMemberStore,
      MessageStore,
      VoiceStateStore,
      PresenceStore,
      RelationshipStore,
      SelectedChannelStore,
      SelectedGuildStore,
      ReadStateStore,
      TypingStore,
      PermissionStore,
    ];
    for (const store of allStores) {
      expect(typeof store.addChangeListener).toBe("function");
      expect(typeof store.removeChangeListener).toBe("function");
    }

    setSelectedContext("g1", "c1");
    expect(selectedGuildCalls).toBe(1);
    expect(selectedChannelCalls).toBe(1);

    // Changing only channel notifies SelectedChannelStore, not SelectedGuildStore
    setSelectedContext("g1", "c2");
    expect(selectedGuildCalls).toBe(1);
    expect(selectedChannelCalls).toBe(2);

    indexMessage({
      id: "m1",
      channel_id: "c1",
      guild_id: "g1",
      author_id: "u1",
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
    expect(messageCalls).toBe(1);
    expect(guildCalls).toBe(1);
    expect(userCalls).toBe(1);

    // Removing listener stops notifications
    MessageStore.removeChangeListener(onMessage);
    indexMessage({
      id: "m2",
      channel_id: "c1",
      guild_id: "g1",
      author_id: "u1",
      content: "hi again",
      timestamp: "2026-12-20T00:00:01Z",
      edited_timestamp: null,
      message_type: 0,
      referenced_message_id: null,
      attachments_json: "[]",
      embeds_json: "[]",
      deleted: false,
      received_at_ms: 2,
    });
    expect(messageCalls).toBe(1);

    // resetCompatStoreState clears all remaining listeners
    resetCompatStoreState();
    setSelectedContext("g2", "c3");
    indexGuildId("g2");
    indexUserId("u2");
    expect(selectedGuildCalls).toBe(1);
    expect(selectedChannelCalls).toBe(2);
    expect(guildCalls).toBe(1);
    expect(userCalls).toBe(1);
  });
});
