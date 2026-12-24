import {
  OptionType,
  definePlugin,
  definePluginSettings,
  snowflakeTimestampMs,
  ui,
  type SunriseClient,
} from "@sunrise/sdk";

export const settings = definePluginSettings({
  indent: {
    type: OptionType.NUMBER,
    title: "JSON indent spaces",
    description: "Number of spaces used when formatting raw JSON.",
    default: 2,
  },
});

function lookupTarget(
  ctx: SunriseClient,
  targetType: string,
  id: string,
  channelId?: string | null,
): Record<string, any> | null {
  if (targetType === "user") {
    return ctx.store.getUser(id);
  }
  if (targetType === "guild") {
    return ctx.store.getGuild(id);
  }
  if (targetType === "channel") {
    return ctx.store.getChannel(id);
  }
  const cached = ctx.store.getMessage(id);
  if (cached) return cached;
  if (channelId) {
    const resp = ctx.rest.get(`/channels/${channelId}/messages?around=${id}&limit=1`);
    if (resp.status >= 200 && resp.status < 300) {
      try {
        const list = JSON.parse(resp.body) as Record<string, any>[];
        if (Array.isArray(list) && list[0]) return list[0];
      } catch {
        return null;
      }
    }
  }
  return null;
}

export default definePlugin({
  id: "view-raw",
  name: "ViewRaw",
  version: "1.0.1",
  description: "Inspect raw JSON payloads for messages, users, channels, and guilds with REST fallback.",
  authors: ["Sunrise"],
  permissions: ["STORE_READ", "REST_SEND", "UI_SLOTS", "COMMANDS"],
  settings,

  start(ctx) {
    const offCmd = ctx.commands.register(
      {
        name: "viewraw",
        description: "Render raw JSON for a message, user, channel, or guild.",
        options: [
          {
            name: "type",
            description: "What the ID belongs to",
            option_type: "String",
            required: false,
            choices: [
              { name: "message", value: "message" },
              { name: "user", value: "user" },
              { name: "channel", value: "channel" },
              { name: "guild", value: "guild" },
            ],
          },
          { name: "id", description: "Target snowflake ID", option_type: "String", required: true },
        ],
      },
      (inv, args) => {
        const targetType = typeof args.type === "string" ? args.type.toLowerCase() : "message";
        const id = typeof args.id === "string" ? args.id : "";
        if (!id) {
          return { ok: false, reply_text: "Target ID is required.", send_content: null };
        }
        const record = lookupTarget(ctx, targetType, id, inv.channel_id !== null ? String(inv.channel_id) : null);
        if (!record) {
          return { ok: false, reply_text: `${targetType} ${id} not found.`, send_content: null };
        }
        const indent = Math.max(0, Math.min(8, Math.trunc(settings.store.indent)));
        const json = JSON.stringify(record, null, indent);
        const created = snowflakeTimestampMs(id);
        const createdText = created ? new Date(Number(created)).toISOString() : "unknown";

        const slotId = targetType === "message" ? "message.accessory" : "settings.page";
        ctx.slots.mount(
          slotId,
          id,
          ui.column(
            {
              classes: ["view-raw-panel"],
              style: { gap: 6, padding: 8, radius: 8, bg: "rgba(20, 22, 30, 0.94)", border_width: 1, border_color: "#384056" },
            },
            ui.row(
              { style: { gap: 8 } },
              ui.badge(`RAW ${targetType.toUpperCase()}`, { style: { fg: "#ffffff", bg: "#5865f2" } }),
              ui.text(`ID ${id} · Created ${createdText}`, { style: { fg: "#9ea8be", font_size: 11 } }),
              ui.button("Close", {
                variant: "secondary",
                onClick: () => ctx.slots.unmount(slotId),
              }),
            ),
            ui.codeBlock("json", json),
          ),
          { intrinsicSize: { min_height: 120 }, scrollPolicy: "Reserve" },
        );

        return { ok: true, reply_text: json, send_content: null };
      },
    );

    return () => {
      offCmd();
      ctx.slots.unmount("message.accessory");
      ctx.slots.unmount("settings.page");
    };
  },
});
