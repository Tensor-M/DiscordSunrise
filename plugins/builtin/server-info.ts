import { definePlugin, snowflakeTimestampMs, ui, type GuildRecord, type SunriseClient } from "@sunrise/sdk";

export function buildServerInfoCard(ctx: SunriseClient, guild: GuildRecord) {
  const owner = guild.owner_id != null ? ctx.store.getUser(guild.owner_id) : null;
  const createdMs = guild.id != null ? snowflakeTimestampMs(guild.id) : null;
  const created = createdMs ? new Date(Number(createdMs)).toISOString().slice(0, 10) : "unknown";
  const roleCount = Object.keys(guild.roles ?? {}).length;
  const memberCount = typeof guild.member_count === "number" && Number.isFinite(guild.member_count) ? guild.member_count : 0;
  const features = Array.isArray(guild.features) ? guild.features : [];

  return ui.column(
    {
      classes: ["server-info-card"],
      style: { gap: 6, padding: 10, radius: 8, bg: "#1a1e27", border_width: 1, border_color: "#2e3444" },
    },
    ui.row(
      { style: { gap: 8 } },
      ui.text(guild.name ?? "Unknown", { style: { fg: "#f2f4f8", font_size: 15, font_weight: 700 } }),
      ui.badge(guild.hydration ?? "Partial", { style: { bg: "#2b3242", fg: "#9cb3e6", font_size: 10 } }),
    ),
    ui.text(`ID: ${guild.id} · Created: ${created}`, { style: { fg: "#94a0b8", font_size: 12 } }),
    ui.text(`Owner: ${owner?.global_name ?? owner?.username ?? guild.owner_id ?? "unknown"}`, {
      style: { fg: "#c8d0e0", font_size: 12 },
    }),
    ui.text(`Members: ${memberCount.toLocaleString()} · Roles: ${roleCount}`, {
      style: { fg: "#c8d0e0", font_size: 12 },
    }),
    ...(features.length > 0
      ? [
          ui.row(
            { style: { gap: 4 } },
            ...features.slice(0, 8).map((feat) =>
              ui.badge(feat, { style: { bg: "rgba(88, 101, 242, 0.2)", fg: "#b4c4ff", font_size: 10 } }),
            ),
          ),
        ]
      : []),
  );
}

export default definePlugin({
  id: "server-info",
  name: "ServerInfo",
  version: "1.0.0",
  description: "Displays detailed guild metadata, features, creation date, owner, and role counts.",
  authors: ["Sunrise"],
  permissions: ["STORE_READ", "UI_SLOTS", "COMMANDS"],

  start(ctx) {
    const offCmd = ctx.commands.register(
      {
        name: "serverinfo",
        description: "Render a summary card for a guild.",
        options: [{ name: "guild_id", description: "Guild snowflake", option_type: "String", required: false }],
      },
      (inv, args) => {
        const guildId =
          typeof args.guild_id === "string" && args.guild_id
            ? args.guild_id
            : inv.guild_id !== null
              ? String(inv.guild_id)
              : "";
        if (!guildId) {
          return { ok: false, reply_text: "Provide a guild_id.", send_content: null };
        }
        const guild = ctx.store.getGuild(guildId);
        if (!guild) {
          return { ok: false, reply_text: `Guild ${guildId} not found in Shadow Store.`, send_content: null };
        }
        ctx.slots.mount("settings.page", guildId, buildServerInfoCard(ctx, guild), {
          intrinsicSize: { min_height: 110 },
          scrollPolicy: "Reserve",
        });
        const memberCount = typeof guild.member_count === "number" && Number.isFinite(guild.member_count) ? guild.member_count : 0;
        const roleCount = Object.keys(guild.roles ?? {}).length;
        return {
          ok: true,
          reply_text: `${guild.name ?? "Unknown"} (${memberCount} members, ${roleCount} roles)`,
          send_content: null,
        };
      },
    );

    return () => {
      offCmd();
      ctx.slots.unmount("settings.page");
    };
  },
});
