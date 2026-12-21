import { OptionType, definePlugin, definePluginSettings, ui, type SunriseClient } from "@sunrise/sdk";

export const settings = definePluginSettings({
  includeDMs: {
    type: OptionType.BOOLEAN,
    title: "Include DM channels",
    description: "Also acknowledge unread DM channels when marking all read.",
    default: true,
  },
});

export function acknowledgeChannels(ctx: SunriseClient, channelIds: string[]): number {
  let acked = 0;
  for (const channelId of channelIds) {
    const readState = ctx.store.getReadState(channelId);
    const channel = ctx.store.getChannel(channelId);
    if (!readState || readState.mention_count === 0) continue;
    if (!settings.store.includeDMs && channel && channel.guild_id === null) continue;
    const msgId = readState.last_message_id ?? channel?.last_message_id;
    if (!msgId) continue;
    const resp = ctx.rest.post(`/channels/${channelId}/messages/${msgId}/ack`, { token: null });
    if (resp.status >= 200 && resp.status < 300) {
      acked += 1;
    }
  }
  return acked;
}

export default definePlugin({
  id: "read-all-notifications",
  name: "ReadAllNotificationsButton",
  version: "1.0.0",
  description: "Adds a server list button and slash command to acknowledge unread channels through the token-blind REST bridge.",
  authors: ["Sunrise"],
  permissions: ["GATEWAY_LISTEN", "STORE_READ", "REST_SEND", "UI_SLOTS", "COMMANDS"],
  subscribedEvents: ["READY", "MESSAGE_CREATE", "MESSAGE_ACK", "CHANNEL_CREATE"],
  settings,

  start(ctx) {
    const trackedChannels = new Set<string>();

    const runAck = () => {
      const count = acknowledgeChannels(ctx, Array.from(trackedChannels));
      ctx.notices.success(`Marked ${count} channel(s) as read.`, 3000);
      return count;
    };

    const mountButton = () => {
      ctx.slots.mount(
        "server_list.item",
        "0",
        ui.button("Read All", {
          variant: "secondary",
          classes: ["read-all-btn"],
          style: { font_size: 10, padding: [4, 6], radius: 6 },
          onClick: () => runAck(),
        }),
        { intrinsicSize: { width: 48, height: 28 }, scrollPolicy: "Reserve" },
      );
    };
    mountButton();

    const offReady = ctx.gateway.on("READY", (payload) => {
      if (Array.isArray(payload.read_state)) {
        for (const rs of payload.read_state) {
          if (rs?.id) trackedChannels.add(String(rs.id));
        }
      }
      if (Array.isArray(payload.private_channels)) {
        for (const ch of payload.private_channels) {
          if (ch?.id) trackedChannels.add(String(ch.id));
        }
      }
      return null;
    });

    const offMsg = ctx.gateway.on("MESSAGE_CREATE", (payload) => {
      if (payload.channel_id) trackedChannels.add(String(payload.channel_id));
      return null;
    });

    const offChannel = ctx.gateway.on("CHANNEL_CREATE", (payload) => {
      if (payload.id) trackedChannels.add(String(payload.id));
      return null;
    });

    const offAck = ctx.gateway.on("MESSAGE_ACK", (payload) => {
      if (payload.channel_id) trackedChannels.delete(String(payload.channel_id));
      return null;
    });

    const offCmd = ctx.commands.register(
      {
        name: "readall",
        description: "Acknowledge all unread channels via token-blind REST calls.",
        options: [],
      },
      () => {
        const count = runAck();
        return {
          ok: true,
          reply_text: `Acknowledged ${count} unread channel(s).`,
          send_content: null,
        };
      },
    );

    return () => {
      offReady();
      offMsg();
      offChannel();
      offAck();
      offCmd();
      ctx.slots.unmount("server_list.item");
    };
  },
});
