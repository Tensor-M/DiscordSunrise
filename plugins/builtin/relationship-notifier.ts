import { OptionType, definePlugin, definePluginSettings } from "@sunrise/sdk";

export const settings = definePluginSettings({
  notifyRemovedFriends: {
    type: OptionType.BOOLEAN,
    title: "Notify removed friends",
    description: "Alert when someone leaves your friends list or removes a pending request.",
    default: true,
  },
  notifyGuildRemoval: {
    type: OptionType.BOOLEAN,
    title: "Notify guild removal",
    description: "Alert when you leave, are kicked, or are removed from a guild.",
    default: true,
  },
  notifyGroupLeave: {
    type: OptionType.BOOLEAN,
    title: "Notify group DM removal",
    description: "Alert when a group DM disappears.",
    default: true,
  },
});

interface RelationshipEntry {
  userId: string;
  username: string;
  type: number;
}

interface GuildEntry {
  id: string;
  name: string;
}

interface HistoryEvent {
  at: string;
  category: string;
  detail: string;
}

const REL_KEY = "rn:relationships";
const GUILD_KEY = "rn:guilds";
const HISTORY_KEY = "rn:history";
const MAX_HISTORY = 100;

export default definePlugin({
  id: "relationship-notifier",
  name: "RelationshipNotifier",
  version: "1.0.0",
  description: "Tracks friends, guilds, and group DMs to alert you when relationships or servers are removed.",
  authors: ["Sunrise"],
  permissions: ["GATEWAY_LISTEN", "STORE_READ", "STORAGE_KV", "COMMANDS"],
  subscribedEvents: [
    "READY",
    "GUILD_CREATE",
    "GUILD_DELETE",
    "RELATIONSHIP_ADD",
    "RELATIONSHIP_REMOVE",
    "CHANNEL_DELETE",
  ],
  settings,

  start(ctx) {
    const relationships = new Map<string, RelationshipEntry>(
      Object.entries(ctx.storage.get<Record<string, RelationshipEntry>>(REL_KEY) ?? {}),
    );
    const guilds = new Map<string, GuildEntry>(
      Object.entries(ctx.storage.get<Record<string, GuildEntry>>(GUILD_KEY) ?? {}),
    );
    const history = ctx.storage.get<HistoryEvent[]>(HISTORY_KEY) ?? [];

    const saveRelationships = () => {
      ctx.storage.set(REL_KEY, Object.fromEntries(relationships.entries()));
    };
    const saveGuilds = () => {
      ctx.storage.set(GUILD_KEY, Object.fromEntries(guilds.entries()));
    };
    const pushHistory = (category: string, detail: string) => {
      history.unshift({ at: new Date().toISOString(), category, detail });
      while (history.length > MAX_HISTORY) history.pop();
      ctx.storage.set(HISTORY_KEY, history);
    };

    const seedFromStore = () => {
      for (const rel of ctx.store.getRelationships()) {
        const userId = String(rel.user_id);
        const user = ctx.store.getUser(userId);
        relationships.set(userId, {
          userId,
          username: user?.global_name ?? user?.username ?? userId,
          type: rel.relationship_type,
        });
      }
      saveRelationships();
    };
    seedFromStore();

    const offReady = ctx.gateway.on("READY", (payload) => {
      if (Array.isArray(payload.relationships)) {
        relationships.clear();
        for (const r of payload.relationships) {
          const userId = String(r.user?.id ?? r.user_id ?? r.id ?? "");
          if (!userId) continue;
          relationships.set(userId, {
            userId,
            username: r.user?.global_name ?? r.user?.username ?? userId,
            type: Number(r.type ?? 0),
          });
        }
        saveRelationships();
      }
      if (Array.isArray(payload.guilds)) {
        for (const g of payload.guilds) {
          const id = String(g.id ?? "");
          if (id && g.name) {
            guilds.set(id, { id, name: String(g.name) });
          }
        }
        saveGuilds();
      }
      return null;
    });

    const offGuildCreate = ctx.gateway.on("GUILD_CREATE", (payload) => {
      const id = String(payload.id ?? "");
      if (!id) return null;
      const existing = ctx.store.getGuild(id);
      guilds.set(id, { id, name: String(payload.name ?? existing?.name ?? id) });
      saveGuilds();
      return null;
    });

    const offGuildDelete = ctx.gateway.on("GUILD_DELETE", (payload) => {
      if (payload.unavailable) return null;
      const id = String(payload.id ?? "");
      const known = guilds.get(id) ?? { id, name: ctx.store.getGuild(id)?.name ?? id };
      guilds.delete(id);
      saveGuilds();
      if (settings.store.notifyGuildRemoval) {
        const msg = `You were removed from or left guild "${known.name}" (${id}).`;
        pushHistory("guild_removed", msg);
        ctx.notices.warning(msg, 6000);
      }
      return null;
    });

    const offRelAdd = ctx.gateway.on("RELATIONSHIP_ADD", (payload) => {
      const userId = String(payload.user?.id ?? payload.user_id ?? payload.id ?? "");
      if (!userId) return null;
      const user = ctx.store.getUser(userId);
      const username = String(payload.user?.global_name ?? payload.user?.username ?? user?.username ?? userId);
      relationships.set(userId, { userId, username, type: Number(payload.type ?? 1) });
      saveRelationships();
      return null;
    });

    const offRelRemove = ctx.gateway.on("RELATIONSHIP_REMOVE", (payload) => {
      const userId = String(payload.id ?? payload.user_id ?? "");
      if (!userId) return null;
      const prev = relationships.get(userId);
      const user = ctx.store.getUser(userId);
      const label = prev?.username ?? user?.global_name ?? user?.username ?? userId;
      relationships.delete(userId);
      saveRelationships();
      if (settings.store.notifyRemovedFriends && (!prev || prev.type === 1 || prev.type === 3 || prev.type === 4)) {
        const detail = `${label} (${userId}) is no longer in your relationships.`;
        pushHistory("relationship_removed", detail);
        ctx.notices.warning(detail, 6000);
      }
      return null;
    });

    const offChannelDelete = ctx.gateway.on("CHANNEL_DELETE", (payload) => {
      if (Number(payload.type) !== 3) return null;
      const id = String(payload.id ?? "");
      const name = String(payload.name ?? id);
      if (settings.store.notifyGroupLeave) {
        const detail = `Group DM "${name}" (${id}) was closed or you were removed.`;
        pushHistory("group_dm_removed", detail);
        ctx.notices.warning(detail, 5000);
      }
      return null;
    });

    const offCmd = ctx.commands.register(
      {
        name: "relhistory",
        description: "Show recent relationship and guild removal events.",
        options: [],
      },
      () => {
        if (history.length === 0) {
          return { ok: true, reply_text: "No relationship removal events recorded.", send_content: null };
        }
        const lines = history.slice(0, 10).map((h) => `[${h.category}] ${h.detail}`);
        return { ok: true, reply_text: lines.join("\n"), send_content: null };
      },
    );

    return () => {
      offReady();
      offGuildCreate();
      offGuildDelete();
      offRelAdd();
      offRelRemove();
      offChannelDelete();
      offCmd();
    };
  },
});
