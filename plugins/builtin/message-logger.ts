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
  /** When it was replaced. */
  until: string;
}

const MAX_MESSAGES = 1000;
const MAX_VERSIONS = 20;
const MAX_TEXT = 1_000_000;
const ONLY_YOU_CAN_SEE_THIS = 1 << 6;
const BLOCKED = 2;

const idsIn = (text: string): string[] => text.match(/\d{17,20}/g) ?? [];

/** Returns whether it is ignored now. */
function toggleIgnored(id: string, name: string): boolean {
  const entries = settings.store.ignored.split(",").map((entry) => entry.trim()).filter(Boolean);
  const others = entries.filter((entry) => !idsIn(entry).includes(id));
  const isNew = others.length === entries.length;
  if (isNew) others.push(`${name.replace(/,|\d{17,}/g, " ").trim()} ${id}`);
  settings.set("ignored", others.join(", "));
  return isNew;
}

/** Reads once who and what is left out, for all messages of an event. */
function readRules(ctx: SunriseClient): (message: LoadedMessage, guildId?: string) => boolean {
  const me = ctx.store.currentUserId();
  // Discord tells who the user is together with who they blocked. Without that, any message could be from either.
  if (me === null) {
    ctx.log("warn", "left out a message, because Discord has not said yet who the user is");
    return () => true;
  }
  // The store has its IDs as numbers, which are not exact.
  const blocked = new Set(
    ctx.store
      .getRelationships()
      .filter((person) => person.relationship_type === BLOCKED)
      .map((person) => Number(person.user_id)),
  );
  const { ignoreSelf, ignoreBots } = settings.store;
  const ignored = idsIn(settings.store.ignored);
  const ignoredNumbers = ignored.map(Number);
  return (message, guildId = message.guild_id) => {
    const { author } = message;
    if (((message.flags ?? 0) & ONLY_YOU_CAN_SEE_THIS) !== 0) return true;
    if ((ignoreSelf && author.id === me) || (ignoreBots && author.bot) || blocked.has(Number(author.id))) return true;
    if (ignored.length === 0) return false;
    if (ignored.includes(message.channel_id) || (guildId !== undefined && ignored.includes(guildId))) return true;
    const channel = ctx.store.getChannel(message.channel_id);
    // It could be in an ignored server.
    if (!channel) return guildId === undefined;
    return channel.parent_id !== null && ignoredNumbers.includes(Number(channel.parent_id));
  };
}

/** Mentions and emoji by name instead of by ID. Spoilers stay hidden. */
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

/** `14:02`, with the date if that was not today. */
function formatTime(timestamp: string): string {
  const at = new Date(timestamp);
  const pad = (n: number) => String(n).padStart(2, "0");
  const time = `${pad(at.getHours())}:${pad(at.getMinutes())}`;
  if (at.toDateString() === new Date().toDateString()) return time;
  return `${at.getFullYear()}-${pad(at.getMonth() + 1)}-${pad(at.getDate())} ${time}`;
}

/** Up to version 1.0.0, messages were saved to the disk. */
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
  version: "1.1.0",
  description: "Keeps deleted messages in the chat and shows what edited ones said before.",
  authors: ["Sunrise"],
  permissions: ["GATEWAY_LISTEN", "GATEWAY_MUTATE", "STORE_READ", "UI_SLOTS", "STORAGE_KV", "COMMANDS"],
  subscribedEvents: ["MESSAGE_UPDATE", "MESSAGE_DELETE", "MESSAGE_DELETE_BULK"],
  settings,

  start(ctx) {
    /** The names of the files of each deleted message. */
    const deleted = new Map<string, string[]>();
    const edited = new Map<string, Version[]>();
    let textLength = 0;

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
      return {
        tree: ui.column({ style: { gap: 2, min_width: 0 } }, ...lines),
        style: files ? { bg: "background-feedback-mod-critical", radius: 4 } : null,
      };
    });

    const forgetVersions = (id: string) => {
      for (const { text } of edited.get(id) ?? []) textLength -= text.length;
      edited.delete(id);
    };

    /** The newest version comes first. */
    const setVersions = (id: string, versions: Version[]) => {
      forgetVersions(id);
      edited.set(id, versions.slice(0, MAX_VERSIONS));
      for (const { text } of edited.get(id)!) textLength += text.length;
      for (const oldest of edited.keys()) {
        if (edited.size <= MAX_MESSAGES && textLength <= MAX_TEXT) break;
        forgetVersions(oldest);
      }
      drawings.refresh(id);
    };

    const keep = (ids: string[], guildId?: string) => {
      if (!settings.store.logDeletes) return;
      const isIgnored = readRules(ctx);
      const kept = ids.filter((id) => {
        const message = ctx.messages.get(id);
        if (!message || isIgnored(message, guildId) || !ctx.messages.keep(id)) return false;
        deleted.set(id, (message.attachments ?? []).map((file) => file.filename));
        return true;
      });
      for (const oldest of deleted.keys()) {
        if (deleted.size <= MAX_MESSAGES) break;
        deleted.delete(oldest);
      }
      if (kept.length > 0) drawings.refresh(kept);
    };

    const stops = [
      removeSavedMessages(ctx),

      // Discord deletes the messages as always. They are only shown on.
      ctx.gateway.on("MESSAGE_DELETE", (event) => keep([String(event.id)], event.guild_id)),
      ctx.gateway.on("MESSAGE_DELETE_BULK", (event) => keep(event.ids.map(String), event.guild_id)),

      ctx.gateway.on("MESSAGE_UPDATE", (event) => {
        if (!settings.store.logEdits || typeof event.content !== "string") return;
        const before = ctx.messages.get(String(event.id));
        if (!before || before.content === event.content || readRules(ctx)(before, event.guild_id)) return;
        const version = { text: before.content, until: event.edited_timestamp ?? new Date().toISOString() };
        setVersions(before.id, [version, ...(edited.get(before.id) ?? [])]);
      }),

      // What was edited while Discord was not connected.
      ctx.messages.onLoaded((messages) => {
        if (!settings.store.logEdits) return;
        const isIgnored = readRules(ctx);
        for (const message of messages) {
          if (!message.edited_timestamp || isIgnored(message)) continue;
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
          drawings.refresh();
          const reply = count === 0 ? "There is nothing to clear." : `Cleared ${count} ${count === 1 ? "message" : "messages"}.`;
          return { ok: true, reply_text: reply, send_content: null };
        },
      ),
    ];

    return () => {
      for (const stop of stops) stop();
      drawings.stop();
      ctx.messages.forget();
    };
  },
});
