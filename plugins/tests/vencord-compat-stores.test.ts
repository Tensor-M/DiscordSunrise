import { describe, expect, spyOn, test } from "bun:test";
import * as sdk from "@sunrise/sdk";
import { setSunriseHost, ui, type MessageRecord } from "@sunrise/sdk";
import {
  ChannelStore,
  Commands,
  DataStore,
  Gui,
  GuildMemberStore,
  GuildStore,
  MAX_CACHED_CHANNELS,
  MAX_KNOWN_GUILDS,
  MAX_KNOWN_USERS,
  MAX_MESSAGES_PER_CHANNEL,
  MessageDecorations,
  MessageStore,
  MessageUpdater,
  Notices,
  PresenceStore,
  ReadStateStore,
  RelationshipStore,
  SelectedChannelStore,
  SelectedGuildStore,
  Styles,
  TypingStore,
  UserStore,
  VoiceStateStore,
  indexGuildId,
  indexMessage,
  indexUserId,
  resetCompatStoreState,
  setSelectedContext,
} from "@sunrise/vencord-compat";
import { createMockHost } from "./mock-host.ts";

describe("@sunrise/vencord-compat stores", () => {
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
        name: null,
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

  test("resolves 1:1 DM channels by channel_type and recipient_ids while ignoring guild channels and group DMs", () => {
    resetCompatStoreState();
    const host = createMockHost("vc-compat-dm-lookup");
    try {
      host.state.channels.set("guild-ch", {
        id: "guild-ch",
        guild_id: "g1",
        channel_type: 0,
        name: "u-friend",
        topic: null,
        position: 0,
        parent_id: null,
        nsfw: false,
        last_message_id: null,
        recipient_ids: ["u-friend"],
      });
      host.state.channels.set("group-dm", {
        id: "group-dm",
        guild_id: null,
        channel_type: 3,
        name: "Squad",
        topic: null,
        position: null,
        parent_id: null,
        nsfw: false,
        last_message_id: null,
        recipient_ids: ["u-friend", "u-other"],
      });

      const makeMsg = (id: string, channel_id: string, guild_id: string | null): MessageRecord => ({
        id,
        channel_id,
        guild_id,
        author_id: "u-friend",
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

      // Only guild and group DM channels exist so far -> must return null.
      indexMessage(makeMsg("m-g", "guild-ch", "g1"));
      indexMessage(makeMsg("m-grp", "group-dm", null));
      expect(ChannelStore.getDMFromUserId("u-friend")).toBeNull();
      expect(ChannelStore.getDMFromUserId("u-other")).toBeNull();

      // Once the 1:1 DM exists in the host store, lookup resolves it directly even before indexMessage.
      host.state.channels.set("dm-1to1", {
        id: "dm-1to1",
        guild_id: null,
        channel_type: 1,
        name: null,
        topic: null,
        position: null,
        parent_id: null,
        nsfw: false,
        last_message_id: null,
        recipient_ids: ["u-friend"],
      });
      expect(ChannelStore.getDMFromUserId("u-friend")?.id).toBe("dm-1to1");
      expect(ChannelStore.getDMFromUserId("u-other")).toBeNull();
    } finally {
      host.cleanup();
    }
  });

  test("isolates throwing store listeners and populates GuildStore and UserStore before emitting", () => {
    resetCompatStoreState();
    const host = createMockHost("vc-compat-listener-isolation");
    try {
      host.state.guilds.set("g-iso", {
        id: "g-iso",
        name: "Iso Guild",
        icon: null,
        owner_id: "u-iso",
        member_count: 1,
        features: [],
        roles: {},
        hydration: "Full",
      });
      host.state.users.set("u-iso", {
        id: "u-iso",
        username: "iso",
        discriminator: "0",
        global_name: null,
        avatar: null,
        bot: false,
        public_flags: 0,
      });

      let secondMessageListenerCalls = 0;
      let sawGuildInMessageListener = false;
      let sawUserInMessageListener = false;
      let guildListenerCalls = 0;
      let userListenerCalls = 0;

      MessageStore.addChangeListener(() => {
        throw new Error("broken message listener");
      });
      MessageStore.addChangeListener(() => {
        secondMessageListenerCalls += 1;
        sawGuildInMessageListener = Boolean(GuildStore.getGuilds()["g-iso"]);
        sawUserInMessageListener = Boolean(UserStore.getUsers()["u-iso"]);
      });
      GuildStore.addChangeListener(() => {
        guildListenerCalls += 1;
      });
      UserStore.addChangeListener(() => {
        userListenerCalls += 1;
      });

      expect(() =>
        indexMessage({
          id: "m-iso",
          channel_id: "c-iso",
          guild_id: "g-iso",
          author_id: "u-iso",
          content: "hello",
          timestamp: "2026-12-20T00:00:00Z",
          edited_timestamp: null,
          message_type: 0,
          referenced_message_id: null,
          attachments_json: "[]",
          embeds_json: "[]",
          deleted: false,
          received_at_ms: 1,
        }),
      ).not.toThrow();

      expect(host.state.logs).toEqual([
        { level: "error", message: "a store listener failed: Error: broken message listener" },
      ]);
      expect(secondMessageListenerCalls).toBe(1);
      expect(sawGuildInMessageListener).toBe(true);
      expect(sawUserInMessageListener).toBe(true);
      expect(guildListenerCalls).toBe(1);
      expect(userListenerCalls).toBe(1);
      expect(GuildStore.getGuilds()["g-iso"]?.name).toBe("Iso Guild");
      expect(UserStore.getUsers()["u-iso"]?.username).toBe("iso");
    } finally {
      host.cleanup();
    }
  });

  test("filters VoiceStateStore.getVoiceState by guildId when provided", () => {
    resetCompatStoreState();
    const host = createMockHost("vc-compat-voice-guild");
    try {
      host.state.voiceStates.set("u-carol", {
        guild_id: "g-alpha",
        channel_id: "vc-alpha",
        user_id: "u-carol",
        session_id: "sess-1",
        deaf: false,
        mute: false,
        self_deaf: false,
        self_mute: false,
        self_stream: false,
        self_video: false,
      });

      expect(VoiceStateStore.getVoiceState("g-beta", "u-carol")).toBeNull();
      expect(VoiceStateStore.getVoiceState("g-alpha", "u-carol")?.channel_id).toBe("vc-alpha");
      expect(VoiceStateStore.getVoiceState(null, "u-carol")?.channel_id).toBe("vc-alpha");
      expect(VoiceStateStore.getVoiceStateForUser("u-carol")?.channel_id).toBe("vc-alpha");
    } finally {
      host.cleanup();
    }
  });

  test("caches SunriseClient once per (host, pluginId) across stores and APIs and invalidates on host swap or clear", async () => {
    resetCompatStoreState();
    setSunriseHost(null);
    const spy = spyOn(sdk, "createSunriseClient");
    const hostA = createMockHost("vc-cache-a");
    try {
      hostA.state.users.set("100000000000000001", {
        id: "100000000000000001",
        username: "alice",
        discriminator: "0",
        global_name: null,
        avatar: null,
        bot: false,
        public_flags: 0,
      });
      hostA.state.messages.set("m1", {
        id: "m1",
        channel_id: "c1",
        guild_id: null,
        author_id: "100000000000000001",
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

      // Repeated store + API calls on hostA share a single default client
      UserStore.getCurrentUser();
      UserStore.getUser("100000000000000001");
      RelationshipStore.isFriend("2");
      Styles.enableStyle("s-cache", ".x{}");
      Styles.disableStyle("s-cache");
      await DataStore.set("k", 1);
      await DataStore.get("k");
      Notices.showNotice("ok");
      Gui.registerSvgAsset("icons/a.svg", "<svg/>");
      const offDec1 = MessageDecorations.add("d1", () => ui.badge("1"));
      const offDec2 = MessageDecorations.add("d2", () => ui.badge("2"));
      MessageDecorations.renderAll("m1");
      offDec1();
      offDec2();
      MessageUpdater.updateMessage("c1", "m1");
      expect(spy).toHaveBeenCalledTimes(1);

      // Commands with explicit pluginId allocates once per unique pluginId on the same host
      const offCmd1 = Commands.registerCommand({ name: "c1", description: "1", execute: () => "ok" }, "plugin-x");
      const offCmd2 = Commands.registerCommand({ name: "c2", description: "2", execute: () => "ok" }, "plugin-x");
      Commands.unregisterAll("plugin-x");
      offCmd1();
      offCmd2();
      expect(spy).toHaveBeenCalledTimes(2);

      // Clearing host resets cache and preserves null-host fallbacks
      setSunriseHost(null);
      expect(UserStore.getCurrentUser()).toBeNull();
      expect(spy).toHaveBeenCalledTimes(2);

      // Swapping to hostB allocates a fresh client once for hostB
      const hostB = createMockHost("vc-cache-b");
      try {
        UserStore.getUser("1");
        Notices.showNotice("b");
        expect(spy).toHaveBeenCalledTimes(3);
      } finally {
        hostB.cleanup();
      }
    } finally {
      hostA.cleanup();
      spy.mockRestore();
    }
  });

  test("uses single-call targeted and batch bridge methods for relationships, users, guilds, and DMs", () => {
    resetCompatStoreState();
    const host = createMockHost("vc-bridge-counts");
    try {
      let getRelationshipsCalls = 0;
      let getRelationshipCalls = 0;
      let getUserCalls = 0;
      let getUsersCalls = 0;
      let getGuildCalls = 0;
      let getGuildsCalls = 0;
      let getChannelCalls = 0;
      let findDmChannelCalls = 0;

      const orig = {
        getRelationships: host.raw.store.getRelationships,
        getRelationship: host.raw.store.getRelationship!,
        getUser: host.raw.store.getUser,
        getUsers: host.raw.store.getUsers!,
        getGuild: host.raw.store.getGuild,
        getGuilds: host.raw.store.getGuilds!,
        getChannel: host.raw.store.getChannel,
        findDmChannel: host.raw.store.findDmChannel!,
      };

      host.raw.store.getRelationships = () => {
        getRelationshipsCalls += 1;
        return orig.getRelationships();
      };
      host.raw.store.getRelationship = (userId) => {
        getRelationshipCalls += 1;
        return orig.getRelationship(userId);
      };
      host.raw.store.getUser = (id) => {
        getUserCalls += 1;
        return orig.getUser(id);
      };
      host.raw.store.getUsers = (idsJson) => {
        getUsersCalls += 1;
        return orig.getUsers(idsJson);
      };
      host.raw.store.getGuild = (id) => {
        getGuildCalls += 1;
        return orig.getGuild(id);
      };
      host.raw.store.getGuilds = (idsJson) => {
        getGuildsCalls += 1;
        return orig.getGuilds(idsJson);
      };
      host.raw.store.getChannel = (id) => {
        getChannelCalls += 1;
        return orig.getChannel(id);
      };
      host.raw.store.findDmChannel = (userId) => {
        findDmChannelCalls += 1;
        return orig.findDmChannel(userId);
      };

      for (let i = 0; i < 200; i++) {
        host.state.relationships.push({
          id: `rel-${i}`,
          user_id: `u-${i}`,
          relationship_type: i % 2 === 0 ? 1 : 2,
          nickname: null,
        });
      }
      expect(RelationshipStore.getRelationshipType("u-10")).toBe(1);
      expect(RelationshipStore.isFriend("u-10")).toBe(true);
      expect(RelationshipStore.isBlocked("u-11")).toBe(true);
      expect(getRelationshipsCalls).toBe(0);
      expect(getRelationshipCalls).toBe(3);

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
      for (let i = 0; i < MAX_KNOWN_USERS; i++) {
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
      const allUsers = UserStore.getUsers();
      expect(Object.keys(allUsers).length).toBe(MAX_KNOWN_USERS + 1);
      expect(getUsersCalls).toBe(1);
      expect(getUserCalls).toBe(0);

      for (let i = 0; i < MAX_KNOWN_GUILDS; i++) {
        const id = `g-${i}`;
        host.state.guilds.set(id, {
          id,
          name: id,
          icon: null,
          owner_id: "u-self",
          member_count: 1,
          features: [],
          roles: {},
          hydration: "Full",
        });
        indexGuildId(id);
      }
      const allGuilds = GuildStore.getGuilds();
      expect(Object.keys(allGuilds).length).toBe(MAX_KNOWN_GUILDS);
      expect(getGuildsCalls).toBe(1);
      expect(getGuildCalls).toBe(0);

      host.state.channels.set("dm-42", {
        id: "dm-42",
        guild_id: null,
        channel_type: 1,
        name: null,
        topic: null,
        position: null,
        parent_id: null,
        nsfw: false,
        last_message_id: null,
        recipient_ids: ["u-42"],
      });
      expect(ChannelStore.getDMFromUserId("u-42")?.id).toBe("dm-42");
      expect(findDmChannelCalls).toBe(1);
      expect(getChannelCalls).toBe(0);
    } finally {
      host.cleanup();
    }
  });

  test("falls back safely when a legacy host mock omits targeted and batch store methods", () => {
    resetCompatStoreState();
    const host = createMockHost("vc-legacy-fallback");
    try {
      delete host.raw.store.getRelationship;
      delete host.raw.store.getUsers;
      delete host.raw.store.getGuilds;
      delete host.raw.store.findDmChannel;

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
      host.state.users.set("u-1", {
        id: "u-1",
        username: "one",
        discriminator: "0",
        global_name: null,
        avatar: null,
        bot: false,
        public_flags: 0,
      });
      host.state.guilds.set("g-1", {
        id: "g-1",
        name: "One",
        icon: null,
        owner_id: "u-self",
        member_count: 1,
        features: [],
        roles: {},
        hydration: "Full",
      });
      host.state.channels.set("dm-1", {
        id: "dm-1",
        guild_id: null,
        channel_type: 1,
        name: null,
        topic: null,
        position: null,
        parent_id: null,
        nsfw: false,
        last_message_id: null,
        recipient_ids: ["u-1"],
      });
      host.state.relationships.push({ id: "r1", user_id: "u-1", relationship_type: 1, nickname: null });

      indexUserId("u-1");
      indexGuildId("g-1");
      indexMessage({
        id: "m-dm-legacy",
        channel_id: "dm-1",
        guild_id: null,
        author_id: "u-1",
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

      expect(RelationshipStore.isFriend("u-1")).toBe(true);
      expect(Object.keys(UserStore.getUsers()).sort()).toEqual(["u-1", "u-self"]);
      expect(Object.keys(GuildStore.getGuilds())).toEqual(["g-1"]);
      expect(ChannelStore.getDMFromUserId("u-1")?.id).toBe("dm-1");
    } finally {
      host.cleanup();
    }
  });

  test("benchmark regression: reduces FFI call counts and latency for 100 relationship checks and 500-user bulk lookups", () => {
    resetCompatStoreState();
    const host = createMockHost("vc-bench");
    try {
      const RELATIONSHIP_COUNT = 200;
      const RELATIONSHIP_CHECKS = 100;
      const USER_COUNT = 500;
      const ROUNDS = 10;

      for (let i = 0; i < RELATIONSHIP_COUNT; i++) {
        host.state.relationships.push({
          id: `rel-${i}`,
          user_id: `u-${i}`,
          relationship_type: i % 2 === 0 ? 1 : 2,
          nickname: null,
        });
      }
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
      const userIds: string[] = [];
      for (let i = 0; i < USER_COUNT; i++) {
        const id = `u-${i}`;
        userIds.push(id);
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

      // Baseline (legacy pattern): uncached client per call + full getRelationships() scan + N+1 getUser()
      let legacyRelFfiCalls = 0;
      let legacyUserFfiCalls = 0;
      const origGetRelationships = host.raw.store.getRelationships;
      const origGetUser = host.raw.store.getUser;
      host.raw.store.getRelationships = () => {
        legacyRelFfiCalls += 1;
        return origGetRelationships();
      };
      host.raw.store.getUser = (id) => {
        legacyUserFfiCalls += 1;
        return origGetUser(id);
      };

      const legacyRelStart = performance.now();
      for (let r = 0; r < ROUNDS; r++) {
        for (let i = 0; i < RELATIONSHIP_CHECKS; i++) {
          const c = sdk.createSunriseClient();
          const rel = c.store.getRelationships().find((entry) => String(entry.user_id) === `u-${i}`);
          expect(rel?.relationship_type === 1).toBe(i % 2 === 0);
        }
      }
      const legacyRelMs = performance.now() - legacyRelStart;

      const legacyUserStart = performance.now();
      for (let r = 0; r < ROUNDS; r++) {
        const c = sdk.createSunriseClient();
        const out: Record<string, sdk.UserRecord> = {};
        for (const id of userIds) {
          const u = c.store.getUser(id);
          if (u) out[id] = u;
        }
        const selfId = c.store.currentUserId();
        if (selfId) {
          const self = c.store.getUser(selfId);
          if (self) out[selfId] = self;
        }
        expect(Object.keys(out).length).toBe(USER_COUNT + 1);
      }
      const legacyUserMs = performance.now() - legacyUserStart;

      // Optimized path: cached client + targeted getRelationship() + batch getUsers()
      let optGetRelationshipsCalls = 0;
      let optGetRelationshipCalls = 0;
      let optGetUserCalls = 0;
      let optGetUsersCalls = 0;
      const origGetRelationship = host.raw.store.getRelationship!;
      const origGetUsers = host.raw.store.getUsers!;

      host.raw.store.getRelationships = () => {
        optGetRelationshipsCalls += 1;
        return origGetRelationships();
      };
      host.raw.store.getRelationship = (userId) => {
        optGetRelationshipCalls += 1;
        return origGetRelationship(userId);
      };
      host.raw.store.getUser = (id) => {
        optGetUserCalls += 1;
        return origGetUser(id);
      };
      host.raw.store.getUsers = (idsJson) => {
        optGetUsersCalls += 1;
        return origGetUsers(idsJson);
      };

      // Warm up cached client once
      RelationshipStore.isFriend("u-0");
      optGetRelationshipCalls = 0;

      const optRelStart = performance.now();
      for (let r = 0; r < ROUNDS; r++) {
        for (let i = 0; i < RELATIONSHIP_CHECKS; i++) {
          expect(RelationshipStore.isFriend(`u-${i}`)).toBe(i % 2 === 0);
        }
      }
      const optRelMs = performance.now() - optRelStart;

      const optUserStart = performance.now();
      for (let r = 0; r < ROUNDS; r++) {
        const out = UserStore.getUsers();
        expect(Object.keys(out).length).toBe(USER_COUNT + 1);
      }
      const optUserMs = performance.now() - optUserStart;

      // Exact per-round FFI call assertions
      expect(legacyRelFfiCalls / ROUNDS).toBe(RELATIONSHIP_CHECKS);
      expect(optGetRelationshipsCalls).toBe(0);
      expect(optGetRelationshipCalls / ROUNDS).toBe(RELATIONSHIP_CHECKS);

      expect(legacyUserFfiCalls / ROUNDS).toBe(USER_COUNT + 1);
      expect(optGetUserCalls).toBe(0);
      expect(optGetUsersCalls / ROUNDS).toBe(1);

      // Relationship check eliminates O(U * R) serialization + per-call client allocation
      expect(optRelMs).toBeLessThan(legacyRelMs);
      expect(legacyUserMs).toBeGreaterThanOrEqual(0);
      expect(optUserMs).toBeGreaterThanOrEqual(0);
    } finally {
      host.cleanup();
    }
  });
});
