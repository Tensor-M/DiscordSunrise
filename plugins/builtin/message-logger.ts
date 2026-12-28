import {
  OptionType,
  definePlugin,
  definePluginSettings,
  ui,
  type LoadedMessage,
  type SunriseClient,
} from "@sunrise/sdk";

export const settings = definePluginSettings({
  logDeletes: {
    type: OptionType.BOOLEAN,
    title: "Keep deleted messages",
    description: "They stay in the chat, with a red background.",
    default: true,
  },
  logEdits: {
    type: OptionType.BOOLEAN,
    title: "Show earlier versions",
    description: "Edited messages show what they said before.",
    default: true,
  },
  ignoreSelf: {
    type: OptionType.BOOLEAN,
    title: "Ignore yourself",
    description: "Leave out your own messages.",
    default: true,
  },
  ignoreBots: {
    type: OptionType.BOOLEAN,
    title: "Ignore bots",
    description: "Leave out messages from bots.",
    default: false,
  },
  ignored: {
    type: OptionType.STRING,
    title: "Ignored servers and channels",
    description: "Type /ml-ignore in a channel to add or remove it. You can also paste IDs here.",
    default: "",
  },
});

interface Version {
  text: string;
  until: string;
}

const MAX_MESSAGES = 1000;
const MAX_VERSIONS = 20;
const MAX_TEXT = 1_000_000;
const ONLY_YOU_CAN_SEE_THIS = 1 << 6;
const BLOCKED = 2;

const idsIn = (text: string): string[] => text.match(/\d{17,20}/g) ?? [];

function toggleIgnored(id: string, name: string): boolean {
  const entries = settings.store.ignored.split(",").map((entry) => entry.trim()).filter(Boolean);
  const others = entries.filter((entry) => !idsIn(entry).includes(id));
  const isNew = others.length === entries.length;
  if (isNew) others.push(`${name.replace(/,|\d{17,}/g, " ").trim()} ${id}`);
  settings.set("ignored", others.join(", "));
  return isNew;
}

function createRuleReader(ctx: SunriseClient) {
  let blocked: Set<string> | null = null;
  let cachedIgnoredRaw: string | null = null;
  let cachedIgnoredIds = new Set<string>();

  const getBlocked = (): Set<string> => {
    if (blocked === null) {
      blocked = new Set(
        ctx.store
          .getRelationships()
          .filter((person) => person.relationship_type === BLOCKED)
          .map((person) => String(person.user_id)),
      );
    }
    return blocked;
  };

  const getIgnoredIds = (): Set<string> => {
    const raw = settings.store.ignored;
    if (raw !== cachedIgnoredRaw) {
      cachedIgnoredRaw = raw;
      cachedIgnoredIds = new Set(idsIn(raw));
    }
    return cachedIgnoredIds;
  };

  const readRules = (): ((message: LoadedMessage, guildId?: string) => boolean) => {
    const me = ctx.store.currentUserId();
    if (me === null) {
      ctx.log("warn", "left out a message, because Discord has not said yet who the user is");
      return () => true;
    }
    const blockedIds = getBlocked();
    const { ignoreSelf, ignoreBots } = settings.store;
    const ignored = getIgnoredIds();
    return (message, guildId = message.guild_id) => {
      const { author } = message;
      if (((message.flags ?? 0) & ONLY_YOU_CAN_SEE_THIS) !== 0) return true;
      if ((ignoreSelf && author.id === me) || (ignoreBots && author.bot) || blockedIds.has(author.id)) return true;
      if (ignored.size === 0) return false;
      if (ignored.has(message.channel_id) || (guildId !== undefined && ignored.has(guildId))) return true;
      const channel = ctx.store.getChannel(message.channel_id);
      if (!channel) return guildId === undefined;
      return channel.parent_id !== null && ignored.has(String(channel.parent_id));
    };
  };

  const invalidateBlocked = () => {
    blocked = null;
  };

  return { readRules, invalidateBlocked };
}

function readable(ctx: SunriseClient, text: string): string {
  const shown = text
    .replace(/\|\|[^]+?\|\|/g, "(spoiler)")
    .replace(/<a?:(\w+):\d+>/g, ":$1:")
    .replace(/<@!?(\d+)>/g, (raw, id) => {
      const user = ctx.store.getUser(id);
      return user ? `@${user.global_name ?? user.username}` : raw;
    })
    .replace(/<#(\d+)>/g, (raw, id) => {
      const name = ctx.store.getChannel(id)?.name;
      return name ? `#${name}` : raw;
    });
  return shown.trim() || "(no text)";
}

function formatTime(timestamp: string): string {
  const at = new Date(timestamp);
  const pad = (n: number) => String(n).padStart(2, "0");
  const time = `${pad(at.getHours())}:${pad(at.getMinutes())}`;
  if (at.toDateString() === new Date().toDateString()) return time;
  return `${at.getFullYear()}-${pad(at.getMonth() + 1)}-${pad(at.getDate())} ${time}`;
}

function removeSavedMessages(ctx: SunriseClient): () => void {
  const stop = ctx.timers.every(250, () => {
    const keys = ctx.storage.listKeys("ml:");
    for (const key of keys.slice(0, 2)) ctx.storage.delete(key);
    if (keys.length <= 2) stop();
  });
  return stop;
}

export default definePlugin({
  id: "message-logger",
  name: "MessageLogger",
  version: "1.2.0",
  description: "Keeps deleted messages in the chat and shows what edited ones said before.",
  authors: ["Sunrise"],
  permissions: ["GATEWAY_LISTEN", "GATEWAY_MUTATE", "STORE_READ", "UI_SLOTS", "STORAGE_KV", "COMMANDS"],
  subscribedEvents: [
    "READY",
    "RELATIONSHIP_ADD",
    "RELATIONSHIP_REMOVE",
    "MESSAGE_UPDATE",
    "MESSAGE_DELETE",
    "MESSAGE_DELETE_BULK",
  ],
  settings,

  start(ctx) {
    const deleted = new Map<string, string[]>();
    const edited = new Map<string, Version[]>();
    let textLength = 0;
    const { readRules, invalidateBlocked } = createRuleReader(ctx);

    const drawings = ctx.gui.decorate("message-content-", (id) => {
      const files = deleted.get(id);
      const versions = edited.get(id) ?? [];
      if (!files && versions.length === 0) return null;
      const lines = versions.map(({ text, until }) =>
        ui.text(readable(ctx, text), {
          tooltip: `Before the edit at ${formatTime(until)}`,
          style: { fg: "text-muted", font_size: 14, min_width: 0 },
        }),
      );
      if (files) {
        lines.unshift(
          ui.text(["Deleted", ...files].join(" · "), {
            style: { fg: "text-feedback-critical", font_size: 12, min_width: 0 },
          }),
        );
      }
      return ui.column({ style: { gap: 2, min_width: 0 } }, ...lines);
    });

    const rows = ctx.gui.decorate("msg-", (id) =>
      deleted.has(id) ? { style: { bg: "background-feedback-mod-critical" } } : null,
    );

    const forgetVersions = (id: string) => {
      for (const { text } of edited.get(id) ?? []) textLength -= text.length;
      edited.delete(id);
    };

    const clearHistory =
      ctx.gui.addMessageMenuItem?.({
        label: "Clear History",
        icon: "icons/ChatX.svg",
        onClick(id) {
          deleted.delete(id);
          forgetVersions(id);
          ctx.messages.forget(id);
          clearHistory?.hide(id);
          drawings.refresh(id);
          rows.refresh(id);
        },
      }) ?? null;

    const unmark = (id: string) => {
      if (!deleted.has(id) && !edited.has(id)) clearHistory?.hide(id);
    };

    const setVersions = (id: string, versions: Version[]) => {
      forgetVersions(id);
      edited.set(id, versions.slice(0, MAX_VERSIONS));
      for (const { text } of edited.get(id)!) textLength += text.length;
      clearHistory?.show(id);
      for (const oldest of edited.keys()) {
        if (edited.size <= MAX_MESSAGES && textLength <= MAX_TEXT) break;
        forgetVersions(oldest);
        unmark(oldest);
      }
      drawings.refresh(id);
    };

    const keep = (ids: string[], guildId?: string) => {
      if (!settings.store.logDeletes) return;
      let isIgnored: ReturnType<typeof readRules> | null = null;
      const kept = ids.filter((id) => {
        const message = ctx.messages.get(id);
        if (!message) return false;
        isIgnored ??= readRules();
        if (isIgnored(message, guildId) || !ctx.messages.keep(id)) return false;
        deleted.set(id, (message.attachments ?? []).map((file) => file.filename));
        return true;
      });
      if (kept.length > 0) clearHistory?.show(kept);
      for (const oldest of deleted.keys()) {
        if (deleted.size <= MAX_MESSAGES) break;
        deleted.delete(oldest);
        unmark(oldest);
      }
      if (kept.length === 0) return;
      drawings.refresh(kept);
      rows.refresh(kept);
    };

    const stops = [
      removeSavedMessages(ctx),

      ctx.gateway.on("READY", invalidateBlocked),
      ctx.gateway.on("RELATIONSHIP_ADD", invalidateBlocked),
      ctx.gateway.on("RELATIONSHIP_REMOVE", invalidateBlocked),

      ctx.gateway.on("MESSAGE_DELETE", (event) => keep([String(event.id)], event.guild_id)),
      ctx.gateway.on("MESSAGE_DELETE_BULK", (event) => keep(event.ids.map(String), event.guild_id)),

      ctx.gateway.on("MESSAGE_UPDATE", (event) => {
        if (!settings.store.logEdits || typeof event.content !== "string") return;
        const before = ctx.messages.get(String(event.id));
        if (!before || before.content === event.content || readRules()(before, event.guild_id)) return;
        const version = { text: before.content, until: event.edited_timestamp ?? new Date().toISOString() };
        setVersions(before.id, [version, ...(edited.get(before.id) ?? [])]);
      }),

      ctx.messages.onLoaded((messages) => {
        if (!settings.store.logEdits) return;
        let isIgnored: ReturnType<typeof readRules> | null = null;
        for (const message of messages) {
          if (!message.edited_timestamp) continue;
          isIgnored ??= readRules();
          if (isIgnored(message)) continue;
          const versions = ctx.store.getMessageEdits(message.id);
          if (versions.length <= (edited.get(message.id)?.length ?? 0)) continue;
          setVersions(
            message.id,
            versions.map((edit) => ({ text: edit.previous_content, until: edit.edited_at })).reverse(),
          );
        }
      }),

      ctx.commands.register(
        {
          name: "ml-ignore",
          description: "Ignore this channel or server in MessageLogger, or stop ignoring it.",
          options: [
            {
              name: "what",
              description: "This channel if you leave it out",
              option_type: "String",
              required: false,
              choices: [
                { name: "channel", value: "channel" },
                { name: "server", value: "server" },
              ],
            },
          ],
        },
        ({ channel_id, guild_id }, { what }) => {
          const isServer = what === "server";
          const id = isServer ? guild_id : channel_id;
          if (id === null) return { ok: false, reply_text: "This chat is not in a server.", send_content: null };
          const channel = ctx.store.getChannel(id)?.name;
          const name = isServer ? (ctx.store.getGuild(id)?.name ?? "this server") : channel ? `#${channel}` : "this chat";
          const reply = toggleIgnored(String(id), name)
            ? `MessageLogger ignores ${name} from now on.`
            : `MessageLogger no longer ignores ${name}.`;
          return { ok: true, reply_text: reply, send_content: null };
        },
      ),

      ctx.commands.register(
        { name: "ml-clear", description: "Remove all deleted messages and earlier versions.", options: [] },
        () => {
          const count = new Set([...deleted.keys(), ...edited.keys()]).size;
          ctx.messages.forget();
          for (const id of edited.keys()) ctx.messages.forget(id);
          deleted.clear();
          edited.clear();
          textLength = 0;
          clearHistory?.hide();
          drawings.refresh();
          rows.refresh();
          const reply = count === 0 ? "There is nothing to clear." : `Cleared ${count} ${count === 1 ? "message" : "messages"}.`;
          return { ok: true, reply_text: reply, send_content: null };
        },
      ),
    ];

    return () => {
      for (const stop of stops) stop();
      drawings.stop();
      rows.stop();
      clearHistory?.stop();
      ctx.messages.forget();
    };
  },
});
