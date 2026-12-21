import {
  OptionType,
  definePlugin,
  definePluginSettings,
  ui,
  type SunriseClient,
  type VNode,
} from "@sunrise/sdk";

export const settings = definePluginSettings({
  logDeletes: {
    type: OptionType.BOOLEAN,
    title: "Log deleted messages",
    description: "Persist deleted messages locally and highlight them inline.",
    default: true,
  },
  logEdits: {
    type: OptionType.BOOLEAN,
    title: "Log message edits",
    description: "Keep edit revisions and render collapsible diffs below messages.",
    default: true,
  },
  ignoreBots: {
    type: OptionType.BOOLEAN,
    title: "Ignore bots",
    description: "Skip messages authored by bot accounts.",
    default: false,
  },
  maxCachedMessages: {
    type: OptionType.SLIDER,
    title: "Max in-memory messages",
    description: "Upper bound on cached messages kept ready for deletion lookup.",
    default: 500,
    min: 50,
    max: 4000,
    step: 50,
  },
  deletedColor: {
    type: OptionType.COLOR,
    title: "Deleted highlight color",
    description: "Accent border and tint for deleted messages.",
    default: "#da373c",
  },
});

export interface LoggedEdit {
  editedAt: string;
  previousContent: string;
  newContent: string;
}

export interface LoggedMessage {
  id: string;
  channelId: string;
  guildId: string | null;
  authorId: string;
  content: string;
  timestamp: string;
  deleted: boolean;
  deletedAt: string | null;
  edits: LoggedEdit[];
}

const MAX_INDEX_ENTRIES = 2000;
const INDEX_KEY = "ml:index";
const MSG_PREFIX = "ml:msg:";

function makeManagedStyle(accent: string): string {
  return `@layer plugin {
  [data-deleted="true"] {
    background: color-mix(in srgb, ${accent} 14%, transparent);
    border-left: 2px solid ${accent};
    padding-left: 8px;
  }
  .ml-diff-card {
    border-radius: 6px;
    padding: 6px 8px;
    margin-top: 4px;
    border-left: 2px solid var(--status-warning);
  }
  .ml-deleted-badge {
    border-radius: 4px;
    padding: 1px 6px;
  }
}`;
}

export default definePlugin({
  id: "message-logger",
  name: "MessageLogger",
  version: "1.0.0",
  description: "Logs deleted and edited messages to persistent KV storage with collapsible diff cards and synthetic replay.",
  authors: ["Sunrise"],
  permissions: [
    "GATEWAY_LISTEN",
    "GATEWAY_MUTATE",
    "GATEWAY_REPLAY",
    "REST_INTERCEPT",
    "STORE_READ",
    "UI_SLOTS",
    "STYLESHEETS",
    "STORAGE_KV",
    "COMMANDS",
  ],
  subscribedEvents: ["MESSAGE_CREATE", "MESSAGE_UPDATE", "MESSAGE_DELETE", "MESSAGE_DELETE_BULK"],
  settings,

  start(ctx) {
    const cache = new Map<string, LoggedMessage>();
    const expanded = new Set<string>();
    const activeGuiRules: string[] = [];
    let indexList = ctx.storage.get<string[]>(INDEX_KEY) ?? [];

    const persistEntry = (entry: LoggedMessage) => {
      ctx.storage.set(`${MSG_PREFIX}${entry.id}`, entry);
      if (!indexList.includes(entry.id)) {
        indexList.push(entry.id);
        while (indexList.length > MAX_INDEX_ENTRIES) {
          const evicted = indexList.shift();
          if (evicted) ctx.storage.delete(`${MSG_PREFIX}${evicted}`);
        }
        ctx.storage.set(INDEX_KEY, indexList);
      }
    };

    const loadEntry = (id: string): LoggedMessage | null => {
      const mem = cache.get(id);
      if (mem) return mem;
      const saved = ctx.storage.get<LoggedMessage>(`${MSG_PREFIX}${id}`);
      if (saved) {
        cache.set(id, saved);
        return saved;
      }
      const stored = ctx.store.getMessage(id);
      if (stored) {
        const entry: LoggedMessage = {
          id: String(stored.id),
          channelId: String(stored.channel_id),
          guildId: stored.guild_id !== null ? String(stored.guild_id) : null,
          authorId: String(stored.author_id),
          content: stored.content,
          timestamp: stored.timestamp,
          deleted: stored.deleted,
          deletedAt: null,
          edits: ctx.store.getMessageEdits(id).map((e) => ({
            editedAt: e.edited_at,
            previousContent: e.previous_content,
            newContent: e.new_content,
          })),
        };
        cache.set(id, entry);
        return entry;
      }
      return null;
    };

    const trimCache = () => {
      const limit = Math.max(50, Math.trunc(settings.store.maxCachedMessages));
      while (cache.size > limit) {
        const oldest = cache.keys().next().value;
        if (!oldest) break;
        cache.delete(oldest);
      }
    };

    const buildAccessory = (entry: LoggedMessage): VNode => {
      const isExpanded = expanded.has(entry.id);
      const children: VNode[] = [];

      if (entry.deleted) {
        children.push(
          ui.row(
            { classes: ["ml-deleted-row"], style: { gap: 6, padding: [2, 4] } },
            ui.badge("Deleted", {
              classes: ["ml-deleted-badge"],
              style: { bg: settings.store.deletedColor, fg: "#ffffff", font_size: 11, font_weight: 600 },
            }),
            ui.text(entry.content || "(empty message)", {
              style: { fg: "#e0e3ea", font_size: 12 },
            }),
          ),
        );
      }

      if (entry.edits.length > 0) {
        const toggleLabel = isExpanded
          ? `Hide ${entry.edits.length} edit(s)`
          : `Show ${entry.edits.length} edit(s)`;
        children.push(
          ui.button(toggleLabel, {
            variant: "secondary",
            classes: ["ml-diff-toggle"],
            onClick: () => {
              if (expanded.has(entry.id)) {
                expanded.delete(entry.id);
              } else {
                expanded.add(entry.id);
              }
              mountAccessory(ctx, entry);
            },
          }),
        );
        if (isExpanded) {
          const diffRows: VNode[] = entry.edits.map((edit) =>
            ui.column(
              { classes: ["ml-diff-entry"], style: { gap: 2, padding: [4, 6] } },
              ui.text(`- ${edit.previousContent}`, {
                style: { fg: "#f25f6a", font_size: 12, monospace: true },
              }),
              ui.text(`+ ${edit.newContent}`, {
                style: { fg: "#43d17a", font_size: 12, monospace: true },
              }),
            ),
          );
          children.push(
            ui.column(
              {
                classes: ["ml-diff-card"],
                style: { gap: 4, bg: "rgba(32, 34, 42, 0.85)", radius: 6, padding: 6 },
              },
              ...diffRows,
            ),
          );
        }
      }

      return ui.column(
        { classes: ["ml-accessory"], style: { gap: 4, padding: [2, 0] } },
        ...children,
      );
    };

    const mountAccessory = (client: SunriseClient, entry: LoggedMessage) => {
      const estimatedHeight =
        (entry.deleted ? 24 : 0) +
        (entry.edits.length > 0 ? 28 : 0) +
        (expanded.has(entry.id) ? entry.edits.length * 40 : 0);
      const accessory = buildAccessory(entry);
      client.slots.mount("message.accessory", entry.id, accessory, {
        intrinsicSize: { min_height: Math.max(24, estimatedHeight) },
        scrollPolicy: "Reserve",
      });
      const ruleId = `ml-${entry.id}`;
      client.gui.append(`#message-content-${entry.id}`, accessory, ruleId);
      if (!activeGuiRules.includes(ruleId)) activeGuiRules.push(ruleId);
      if (entry.deleted) {
        const styleRuleId = `ml-del-style-${entry.id}`;
        client.gui.patchStyle(
          `#message-content-${entry.id}`,
          { border_width: 2, border_color: settings.store.deletedColor, padding: [2, 6] },
          styleRuleId,
        );
        if (!activeGuiRules.includes(styleRuleId)) activeGuiRules.push(styleRuleId);
      }
      while (activeGuiRules.length > 128) {
        const evicted = activeGuiRules.shift();
        if (evicted) client.gui.removeRule(evicted);
      }
    };

    const handleDelete = (messageId: string, channelId?: string) => {
      if (!settings.store.logDeletes) return false;
      const entry = loadEntry(messageId);
      if (!entry) return false;
      entry.deleted = true;
      entry.deletedAt = new Date().toISOString();
      persistEntry(entry);
      ctx.meta.set(entry.id, "deleted", true);
      mountAccessory(ctx, entry);
      ctx.gateway.replay("MESSAGE_UPDATE", {
        id: entry.id,
        channel_id: channelId ?? entry.channelId,
        guild_id: entry.guildId,
        author: { id: entry.authorId },
        content: entry.content,
        timestamp: entry.timestamp,
        sunrise_deleted: true,
      });
      return true;
    };

    const offStyle = ctx.styles.add("message-logger.style", makeManagedStyle(settings.store.deletedColor), 1);

    const offCreate = ctx.gateway.on("MESSAGE_CREATE", (payload) => {
      const id = payload.id ? String(payload.id) : "";
      if (!id) return null;
      if (settings.store.ignoreBots && payload.author?.bot) return null;
      const entry: LoggedMessage = {
        id,
        channelId: payload.channel_id ? String(payload.channel_id) : "",
        guildId: payload.guild_id ? String(payload.guild_id) : null,
        authorId: payload.author?.id ? String(payload.author.id) : "",
        content: typeof payload.content === "string" ? payload.content : "",
        timestamp: typeof payload.timestamp === "string" ? payload.timestamp : new Date().toISOString(),
        deleted: false,
        deletedAt: null,
        edits: [],
      };
      cache.set(id, entry);
      trimCache();
      return null;
    });

    const offUpdate = ctx.gateway.on("MESSAGE_UPDATE", (payload) => {
      if (payload.sunrise_deleted) return null;
      if (!settings.store.logEdits) return null;
      const id = payload.id ? String(payload.id) : "";
      if (!id || typeof payload.content !== "string") return null;
      const entry = loadEntry(id);
      if (!entry) {
        cache.set(id, {
          id,
          channelId: payload.channel_id ? String(payload.channel_id) : "",
          guildId: payload.guild_id ? String(payload.guild_id) : null,
          authorId: payload.author?.id ? String(payload.author.id) : "",
          content: payload.content,
          timestamp: typeof payload.timestamp === "string" ? payload.timestamp : new Date().toISOString(),
          deleted: false,
          deletedAt: null,
          edits: [],
        });
        trimCache();
        return null;
      }
      if (entry.content !== payload.content) {
        const edit: LoggedEdit = {
          editedAt: typeof payload.edited_timestamp === "string" ? payload.edited_timestamp : new Date().toISOString(),
          previousContent: entry.content,
          newContent: payload.content,
        };
        entry.edits.push(edit);
        entry.content = payload.content;
        persistEntry(entry);
        ctx.meta.set(entry.id, "editCount", entry.edits.length);
        mountAccessory(ctx, entry);
      }
      return null;
    });

    const offDelete = ctx.gateway.on("MESSAGE_DELETE", (payload) => {
      const id = payload.id ? String(payload.id) : "";
      const channelId = payload.channel_id ? String(payload.channel_id) : undefined;
      if (id && handleDelete(id, channelId)) {
        return "Drop";
      }
      return null;
    });

    const offBulkDelete = ctx.gateway.on("MESSAGE_DELETE_BULK", (payload) => {
      const ids: string[] = Array.isArray(payload.ids) ? payload.ids.map(String) : [];
      const channelId = payload.channel_id ? String(payload.channel_id) : undefined;
      let handled = false;
      for (const id of ids) {
        if (handleDelete(id, channelId)) handled = true;
      }
      return handled ? "Drop" : null;
    });

    const offRest = ctx.rest.onResponse((req, resp) => {
      if (req.method.toUpperCase() !== "GET" || !/\/channels\/\d+\/messages(?:\?|$)/i.test(req.path)) {
        return null;
      }
      if (resp.status < 200 || resp.status >= 300) return null;
      try {
        const rows = JSON.parse(resp.body) as Record<string, any>[];
        if (!Array.isArray(rows)) return null;
        for (const row of rows) {
          const id = row?.id ? String(row.id) : "";
          if (!id) continue;
          const saved = ctx.storage.get<LoggedMessage>(`${MSG_PREFIX}${id}`);
          if (saved && (saved.deleted || saved.edits.length > 0)) {
            cache.set(id, saved);
            mountAccessory(ctx, saved);
          }
        }
      } catch {
        return null;
      }
      return null;
    });

    const offStats = ctx.commands.register(
      {
        name: "ml-stats",
        description: "Display MessageLogger storage counts.",
        options: [],
      },
      () => {
        let deleted = 0;
        let edited = 0;
        for (const id of indexList) {
          const entry = loadEntry(id);
          if (!entry) continue;
          if (entry.deleted) deleted += 1;
          if (entry.edits.length > 0) edited += 1;
        }
        return {
          ok: true,
          reply_text: `MessageLogger: ${deleted} deleted, ${edited} edited (${indexList.length} persisted, ${cache.size} cached).`,
          send_content: null,
        };
      },
    );

    const offClear = ctx.commands.register(
      {
        name: "ml-clear",
        description: "Clear persisted MessageLogger history.",
        options: [],
      },
      () => {
        for (const id of indexList) {
          ctx.storage.delete(`${MSG_PREFIX}${id}`);
        }
        indexList = [];
        cache.clear();
        expanded.clear();
        ctx.storage.set(INDEX_KEY, indexList);
        ctx.meta.clear();
        ctx.slots.unmount("message.accessory");
        return { ok: true, reply_text: "MessageLogger history cleared.", send_content: null };
      },
    );

    return () => {
      offStyle();
      offCreate();
      offUpdate();
      offDelete();
      offBulkDelete();
      offRest();
      offStats();
      offClear();
      for (const id of activeGuiRules) ctx.gui.removeRule(id);
      ctx.slots.unmount("message.accessory");
    };
  },

  onSettingChange(key, value, ctx) {
    if (key === "deletedColor" && typeof value === "string") {
      ctx.styles.add("message-logger.style", makeManagedStyle(value), 1);
    }
  },
});
