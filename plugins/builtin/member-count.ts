import { OptionType, definePlugin, definePluginSettings, ui, type SunriseClient } from "@sunrise/sdk";

export const settings = definePluginSettings({
  showOnline: {
    type: OptionType.BOOLEAN,
    title: "Show online count",
    description: "Display cached online presence count alongside total members.",
    default: true,
  },
  showVoice: {
    type: OptionType.BOOLEAN,
    title: "Show voice count",
    description: "Display active voice user count when available.",
    default: false,
  },
});

export interface GuildCounts {
  guildId: string;
  total: number;
  online: number;
  voice: number;
}

export default definePlugin({
  id: "member-count",
  name: "MemberCount",
  version: "1.0.0",
  description: "Displays guild total, online, and active voice member counts in the header bar.",
  authors: ["Sunrise"],
  permissions: ["GATEWAY_LISTEN", "STORE_READ", "UI_SLOTS", "COMMANDS"],
  subscribedEvents: [
    "GUILD_CREATE",
    "GUILD_UPDATE",
    "GUILD_MEMBER_ADD",
    "GUILD_MEMBER_REMOVE",
    "PRESENCE_UPDATE",
    "VOICE_STATE_UPDATE",
  ],
  settings,

  start(ctx) {
    const guildCounts = new Map<string, GuildCounts>();
    const onlineUsers = new Map<string, Set<string>>();
    const voiceUsers = new Map<string, Set<string>>();

    const renderGuild = (client: SunriseClient, guildId: string) => {
      const counts = guildCounts.get(guildId);
      if (!counts) return;
      const pills = [
        ui.badge(`${counts.total.toLocaleString()} members`, {
          classes: ["mc-total"],
          style: { bg: "#2b2f3b", fg: "#d8dee9", font_size: 11 },
        }),
      ];
      if (settings.store.showOnline) {
        pills.push(
          ui.badge(`${counts.online.toLocaleString()} online`, {
            classes: ["mc-online"],
            style: { bg: "rgba(35, 165, 90, 0.2)", fg: "#43d17a", font_size: 11 },
          }),
        );
      }
      if (settings.store.showVoice) {
        pills.push(
          ui.badge(`${counts.voice} voice`, {
            classes: ["mc-voice"],
            style: { bg: "rgba(88, 101, 242, 0.2)", fg: "#9bb3ff", font_size: 11 },
          }),
        );
      }
      client.meta.set(guildId, "memberCount", counts.total);
      client.meta.set(guildId, "onlineCount", counts.online);
      client.slots.mount(
        "headerbar.action",
        guildId,
        ui.row({ classes: ["member-count-bar"], style: { gap: 4, padding: [2, 4] } }, ...pills),
        { intrinsicSize: { height: 22 }, scrollPolicy: "Reserve" },
      );
    };

    const ensureGuild = (guildId: string, fallbackTotal = 0): GuildCounts => {
      let existing = guildCounts.get(guildId);
      if (!existing) {
        const stored = ctx.store.getGuild(guildId);
        existing = {
          guildId,
          total: stored?.member_count ?? fallbackTotal,
          online: onlineUsers.get(guildId)?.size ?? 0,
          voice: voiceUsers.get(guildId)?.size ?? 0,
        };
        guildCounts.set(guildId, existing);
      }
      return existing;
    };

    const offGuildCreate = ctx.gateway.on("GUILD_CREATE", (payload) => {
      const guildId = String(payload.id ?? "");
      if (!guildId) return null;
      const online = new Set<string>();
      if (Array.isArray(payload.presences)) {
        for (const p of payload.presences) {
          const uid = String(p.user?.id ?? "");
          if (uid && p.status && p.status !== "offline") online.add(uid);
        }
      }
      const voice = new Set<string>();
      if (Array.isArray(payload.voice_states)) {
        for (const vs of payload.voice_states) {
          const uid = String(vs.user_id ?? "");
          if (uid && vs.channel_id) voice.add(uid);
        }
      }
      onlineUsers.set(guildId, online);
      voiceUsers.set(guildId, voice);
      guildCounts.set(guildId, {
        guildId,
        total: Number(payload.member_count ?? ctx.store.getGuild(guildId)?.member_count ?? 0),
        online: online.size,
        voice: voice.size,
      });
      renderGuild(ctx, guildId);
      return null;
    });

    const offGuildUpdate = ctx.gateway.on("GUILD_UPDATE", (payload) => {
      const guildId = String(payload.id ?? "");
      if (!guildId) return null;
      const counts = ensureGuild(guildId);
      if (typeof payload.member_count === "number") counts.total = payload.member_count;
      renderGuild(ctx, guildId);
      return null;
    });

    const offMemberAdd = ctx.gateway.on("GUILD_MEMBER_ADD", (payload) => {
      const guildId = String(payload.guild_id ?? "");
      if (!guildId) return null;
      const counts = ensureGuild(guildId);
      counts.total += 1;
      renderGuild(ctx, guildId);
      return null;
    });

    const offMemberRemove = ctx.gateway.on("GUILD_MEMBER_REMOVE", (payload) => {
      const guildId = String(payload.guild_id ?? "");
      if (!guildId) return null;
      const counts = ensureGuild(guildId);
      counts.total = Math.max(0, counts.total - 1);
      const uid = String(payload.user?.id ?? "");
      if (uid) onlineUsers.get(guildId)?.delete(uid);
      counts.online = onlineUsers.get(guildId)?.size ?? 0;
      renderGuild(ctx, guildId);
      return null;
    });

    const offPresence = ctx.gateway.on("PRESENCE_UPDATE", (payload) => {
      const guildId = String(payload.guild_id ?? "");
      const uid = String(payload.user?.id ?? "");
      if (!guildId || !uid) return null;
      const set = onlineUsers.get(guildId) ?? new Set<string>();
      if (payload.status === "offline") {
        set.delete(uid);
      } else {
        set.add(uid);
      }
      onlineUsers.set(guildId, set);
      const counts = ensureGuild(guildId);
      counts.online = set.size;
      renderGuild(ctx, guildId);
      return null;
    });

    const offVoice = ctx.gateway.on("VOICE_STATE_UPDATE", (payload) => {
      const guildId = String(payload.guild_id ?? "");
      const uid = String(payload.user_id ?? "");
      if (!guildId || !uid) return null;
      const set = voiceUsers.get(guildId) ?? new Set<string>();
      if (payload.channel_id) {
        set.add(uid);
      } else {
        set.delete(uid);
      }
      voiceUsers.set(guildId, set);
      const counts = ensureGuild(guildId);
      counts.voice = set.size;
      renderGuild(ctx, guildId);
      return null;
    });

    const offCmd = ctx.commands.register(
      {
        name: "membercount",
        description: "Print member counts for the current or specified guild.",
        options: [{ name: "guild_id", description: "Optional guild ID", option_type: "String", required: false }],
      },
      (inv, args) => {
        const guildId =
          typeof args.guild_id === "string" && args.guild_id
            ? args.guild_id
            : inv.guild_id !== null
              ? String(inv.guild_id)
              : "";
        if (!guildId) {
          return { ok: false, reply_text: "Specify a guild_id.", send_content: null };
        }
        const counts = ensureGuild(guildId);
        return {
          ok: true,
          reply_text: `${counts.total} total, ${counts.online} online, ${counts.voice} in voice`,
          send_content: null,
        };
      },
    );

    return () => {
      offGuildCreate();
      offGuildUpdate();
      offMemberAdd();
      offMemberRemove();
      offPresence();
      offVoice();
      offCmd();
      for (const guildId of guildCounts.keys()) {
        ctx.meta.remove(guildId, "memberCount");
        ctx.meta.remove(guildId, "onlineCount");
      }
      ctx.meta.clear();
      guildCounts.clear();
      onlineUsers.clear();
      voiceUsers.clear();
      ctx.slots.unmount("headerbar.action");
    };
  },
});
