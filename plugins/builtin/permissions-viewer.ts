import { definePlugin, ui, type GuildRecord, type MemberRecord } from "@sunrise/sdk";

export const PERMISSION_FLAGS: [string, bigint][] = [
  ["CREATE_INSTANT_INVITE", 1n << 0n],
  ["KICK_MEMBERS", 1n << 1n],
  ["BAN_MEMBERS", 1n << 2n],
  ["ADMINISTRATOR", 1n << 3n],
  ["MANAGE_CHANNELS", 1n << 4n],
  ["MANAGE_GUILD", 1n << 5n],
  ["ADD_REACTIONS", 1n << 6n],
  ["VIEW_AUDIT_LOG", 1n << 7n],
  ["PRIORITY_SPEAKER", 1n << 8n],
  ["STREAM", 1n << 9n],
  ["VIEW_CHANNEL", 1n << 10n],
  ["SEND_MESSAGES", 1n << 11n],
  ["SEND_TTS_MESSAGES", 1n << 12n],
  ["MANAGE_MESSAGES", 1n << 13n],
  ["EMBED_LINKS", 1n << 14n],
  ["ATTACH_FILES", 1n << 15n],
  ["READ_MESSAGE_HISTORY", 1n << 16n],
  ["MENTION_EVERYONE", 1n << 17n],
  ["USE_EXTERNAL_EMOJIS", 1n << 18n],
  ["CONNECT", 1n << 20n],
  ["SPEAK", 1n << 21n],
  ["MUTE_MEMBERS", 1n << 22n],
  ["DEAFEN_MEMBERS", 1n << 23n],
  ["MOVE_MEMBERS", 1n << 24n],
  ["MANAGE_NICKNAMES", 1n << 27n],
  ["MANAGE_ROLES", 1n << 28n],
  ["MANAGE_WEBHOOKS", 1n << 29n],
  ["MANAGE_THREADS", 1n << 34n],
  ["SEND_MESSAGES_IN_THREADS", 1n << 38n],
  ["MODERATE_MEMBERS", 1n << 40n],
];

const ADMINISTRATOR_BIT = 1n << 3n;

function parsePermissionBits(raw: unknown): bigint {
  if (typeof raw === "bigint") return raw;
  if (typeof raw === "number") return Number.isFinite(raw) && Number.isInteger(raw) ? BigInt(raw) : 0n;
  if (typeof raw === "string") {
    const trimmed = raw.trim();
    if (!trimmed) return 0n;
    try {
      return BigInt(trimmed);
    } catch {
      return 0n;
    }
  }
  return 0n;
}

export function computeMemberPermissions(guild: GuildRecord, member: MemberRecord): bigint {
  if (guild.owner_id != null && member.user_id != null && String(guild.owner_id) === String(member.user_id)) {
    return PERMISSION_FLAGS.reduce((acc, [, bit]) => acc | bit, 0n);
  }
  let bits = 0n;
  const roles = guild.roles ?? {};
  const everyone = roles[String(guild.id)];
  if (everyone) bits |= parsePermissionBits(everyone.permissions);
  const memberRoles = Array.isArray(member.roles) ? member.roles : [];
  for (const roleId of memberRoles) {
    const role = roles[String(roleId)];
    if (role) bits |= parsePermissionBits(role.permissions);
  }
  if ((bits & ADMINISTRATOR_BIT) !== 0n) {
    return PERMISSION_FLAGS.reduce((acc, [, bit]) => acc | bit, 0n);
  }
  return bits;
}

export function listPermissionNames(bits: bigint): string[] {
  return PERMISSION_FLAGS.filter(([, bit]) => (bits & bit) !== 0n).map(([name]) => name);
}

export default definePlugin({
  id: "permissions-viewer",
  name: "PermissionsViewer",
  version: "1.0.0",
  description: "Computes and displays effective guild member permissions from the Shadow State Store.",
  authors: ["Sunrise"],
  permissions: ["STORE_READ", "UI_SLOTS", "COMMANDS"],

  start(ctx) {
    const offCmd = ctx.commands.register(
      {
        name: "permissions",
        description: "Inspect effective permissions for a member in a guild.",
        options: [
          { name: "guild_id", description: "Guild snowflake", option_type: "String", required: false },
          { name: "user_id", description: "User snowflake", option_type: "String", required: false },
        ],
      },
      (inv, args) => {
        const guildId =
          typeof args.guild_id === "string" && args.guild_id
            ? args.guild_id
            : inv.guild_id !== null
              ? String(inv.guild_id)
              : "";
        const userId =
          typeof args.user_id === "string" && args.user_id
            ? args.user_id
            : ctx.store.currentUserId() ?? "";
        if (!guildId || !userId) {
          return { ok: false, reply_text: "Provide guild_id and user_id.", send_content: null };
        }
        const guild = ctx.store.getGuild(guildId);
        const member = ctx.store.getMember(guildId, userId);
        if (!guild || !member) {
          return { ok: false, reply_text: "Guild or member record not cached.", send_content: null };
        }
        const bits = computeMemberPermissions(guild, member);
        const names = listPermissionNames(bits);
        ctx.slots.mount(
          "settings.page",
          userId,
          ui.column(
            { classes: ["permissions-viewer-card"], style: { gap: 6, padding: 8, radius: 8, bg: "#1c2029" } },
            ui.text(`Permissions in ${guild.name} (${names.length})`, {
              style: { fg: "#eef1f7", font_size: 13, font_weight: 600 },
            }),
            ui.row(
              { style: { gap: 4 } },
              ...names.map((name) =>
                ui.badge(name, {
                  style: {
                    bg: name === "ADMINISTRATOR" ? "rgba(218, 55, 60, 0.25)" : "rgba(88, 101, 242, 0.2)",
                    fg: "#dfe5f5",
                    font_size: 10,
                  },
                }),
              ),
            ),
          ),
          { intrinsicSize: { min_height: 80 }, scrollPolicy: "Reserve" },
        );
        return {
          ok: true,
          reply_text: names.join(", "),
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
