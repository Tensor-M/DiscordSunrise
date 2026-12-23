import { describe, expect, test } from "bun:test";
import { ui } from "@sunrise/sdk";
import {
  ChannelStore,
  ContextMenu,
  DataStore,
  Devs,
  Forms,
  GuildMemberStore,
  GuildStore,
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
  Styles,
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
});
