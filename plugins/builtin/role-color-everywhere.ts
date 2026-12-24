import { OptionType, definePlugin, definePluginSettings, expr, type SunriseClient } from "@sunrise/sdk";

export const settings = definePluginSettings({
  applyToAuthors: {
    type: OptionType.BOOLEAN,
    title: "Color message author headers",
    description: "Populate role color metadata for message authors.",
    default: true,
  },
  applyToMembers: {
    type: OptionType.BOOLEAN,
    title: "Color member list rows",
    description: "Populate role color metadata on member list rows.",
    default: true,
  },
});

const ROLE_COLOR_STYLE = `@layer plugin {
  .role-color-dot {
    width: 6px;
    height: 6px;
    border-radius: 999px;
  }
}`;

export function intColorToHex(color: number): string {
  return `#${(color & 0xffffff).toString(16).padStart(6, "0")}`;
}

export function resolveHighestRoleColor(ctx: SunriseClient, guildId: string, userId: string): string | null {
  const guild = ctx.store.getGuild(guildId);
  const member = ctx.store.getMember(guildId, userId);
  if (!guild || !member) return null;
  const guildRoles = guild.roles;
  const memberRoles = member.roles;
  if (!guildRoles || !Array.isArray(memberRoles)) return null;
  let bestPos = -1;
  let bestColor = 0;
  for (const roleId of memberRoles) {
    const role = guildRoles[String(roleId)];
    if (!role || !role.color) continue;
    if (role.position > bestPos) {
      bestPos = role.position;
      bestColor = role.color;
    }
  }
  return bestColor !== 0 ? intColorToHex(bestColor) : null;
}

export default definePlugin({
  id: "role-color-everywhere",
  name: "RoleColorEverywhere",
  version: "1.0.0",
  description: "Applies each member's highest role color to author headers and member list decorators.",
  authors: ["Sunrise"],
  permissions: ["GATEWAY_LISTEN", "STORE_READ", "UI_SLOTS", "STYLESHEETS"],
  subscribedEvents: ["MESSAGE_CREATE", "GUILD_MEMBER_UPDATE", "GUILD_ROLE_UPDATE"],
  settings,
  managedStyle: ROLE_COLOR_STYLE,

  start(ctx) {
    const offAuthorTpl = ctx.slots.mountTemplate("message.author", {
      when: expr.and(expr.setting("applyToAuthors"), expr.meta("roleColor")),
      badgeText: expr.meta("roleColorLabel"),
      fg: expr.meta("roleColor"),
      classes: ["role-color-dot"],
    });

    const offCreate = ctx.gateway.on("MESSAGE_CREATE", (payload) => {
      const guildId = payload.guild_id ? String(payload.guild_id) : "";
      const userId = payload.author?.id ? String(payload.author.id) : "";
      const msgId = payload.id ? String(payload.id) : "";
      if (!guildId || !userId || !msgId) return null;
      const color = resolveHighestRoleColor(ctx, guildId, userId);
      if (color) {
        ctx.meta.set(msgId, "roleColor", color);
        ctx.meta.set(msgId, "roleColorLabel", "●");
        ctx.meta.set(userId, "roleColor", color);
      }
      return null;
    });

    const offMember = ctx.gateway.on("GUILD_MEMBER_UPDATE", (payload) => {
      const guildId = payload.guild_id ? String(payload.guild_id) : "";
      const userId = payload.user?.id ? String(payload.user.id) : "";
      if (!guildId || !userId) return null;
      const color = resolveHighestRoleColor(ctx, guildId, userId);
      if (color) {
        ctx.meta.set(userId, "roleColor", color);
      } else {
        ctx.meta.remove(userId, "roleColor");
      }
      return null;
    });

    const offRole = ctx.gateway.on("GUILD_ROLE_UPDATE", (payload) => {
      const guildId = payload.guild_id ? String(payload.guild_id) : "";
      if (guildId) ctx.meta.set(guildId, "rolesUpdatedAt", Date.now());
      return null;
    });

    return () => {
      offAuthorTpl();
      offCreate();
      offMember();
      offRole();
      ctx.meta.clear();
    };
  },
});
