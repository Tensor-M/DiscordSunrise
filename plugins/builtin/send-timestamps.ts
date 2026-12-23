import { OptionType, definePlugin, definePluginSettings } from "@sunrise/sdk";

const FORMATS = [
  { label: "Relative (R)", value: "R", default: true },
  { label: "Short Time (t)", value: "t" },
  { label: "Long Time (T)", value: "T" },
  { label: "Short Date (d)", value: "d" },
  { label: "Long Date (D)", value: "D" },
  { label: "Short Date/Time (f)", value: "f" },
  { label: "Long Date/Time (F)", value: "F" },
];

export const settings = definePluginSettings({
  defaultFormat: {
    type: OptionType.SELECT,
    title: "Default timestamp style",
    description: "Discord <t:unix:style> flag used when none is specified.",
    default: "R",
    options: FORMATS,
  },
});

const MESSAGE_SEND_RE = /\/channels\/\d+\/messages(?:\?|$)/i;
const INLINE_TS_RE = /\{\{ts:(.+?)(?::([tTdDfFR]))?\}\}/g;

export function parseTimestampInput(input: string, nowMs = Date.now()): number | null {
  const raw = input.trim();
  if (!raw) return null;
  if (raw.toLowerCase().startsWith("unix:")) {
    const val = Number(raw.slice(5).trim());
    return Number.isFinite(val) ? Math.floor(val) : null;
  }
  const relMatch = raw.match(/^(?:in\s+)?([+-]?\d+)\s*(s|sec|secs|m|min|mins|h|hr|hrs|d|day|days|w|wk|wks)$/i);
  if (relMatch) {
    const amount = Number(relMatch[1]);
    const unit = relMatch[2].toLowerCase();
    const mult = unit.startsWith("s")
      ? 1
      : unit.startsWith("m")
        ? 60
        : unit.startsWith("h")
          ? 3600
          : unit.startsWith("d")
            ? 86400
            : 604800;
    return Math.floor(nowMs / 1000) + amount * mult;
  }
  const timeOnly = raw.match(/^(\d{1,2}):(\d{2})(?::(\d{2}))?$/);
  if (timeOnly) {
    const d = new Date(nowMs);
    d.setHours(Number(timeOnly[1]), Number(timeOnly[2]), Number(timeOnly[3] ?? 0), 0);
    return Math.floor(d.getTime() / 1000);
  }
  const parsed = Date.parse(raw);
  if (Number.isFinite(parsed)) {
    return Math.floor(parsed / 1000);
  }
  return null;
}

export function expandInlineTimestamps(content: string, defaultStyle = "R", nowMs = Date.now()): string {
  return content.replace(INLINE_TS_RE, (full, exprText: string, style?: string) => {
    const unix = parseTimestampInput(exprText, nowMs);
    if (unix === null) return full;
    return `<t:${unix}:${style ?? defaultStyle}>`;
  });
}

export default definePlugin({
  id: "send-timestamps",
  name: "SendTimestamps",
  version: "1.0.1",
  description: "Converts relative or natural timestamps into Discord <t:unix:style> tags via /timestamp or {{ts:...}} syntax.",
  authors: ["Sunrise"],
  permissions: ["REST_INTERCEPT", "COMMANDS"],
  settings,

  start(ctx) {
    const offRest = ctx.rest.onRequest((req) => {
      if (req.method.toUpperCase() !== "POST" || !MESSAGE_SEND_RE.test(req.path) || !req.body) return null;
      try {
        const parsed = JSON.parse(req.body) as Record<string, any>;
        if (typeof parsed.content !== "string") return null;
        const expanded = expandInlineTimestamps(parsed.content, settings.store.defaultFormat);
        if (expanded === parsed.content) return null;
        return { ...req, body: JSON.stringify({ ...parsed, content: expanded }) };
      } catch {
        return null;
      }
    });

    const offCmd = ctx.commands.register(
      {
        name: "timestamp",
        description: "Format a time expression into a Discord timestamp tag.",
        options: [
          { name: "time", description: "e.g. in 15m, 18:30, 2026-12-31, or unix:1700000000", option_type: "String", required: true },
          {
            name: "style",
            description: "How Discord shows it",
            option_type: "String",
            required: false,
            choices: FORMATS.map(({ label, value }) => ({ name: label, value })),
          },
        ],
      },
      (_inv, args) => {
        const rawTime = typeof args.time === "string" ? args.time : "";
        const styleRaw = typeof args.style === "string" ? args.style : settings.store.defaultFormat;
        const style = /^[tTdDfFR]$/.test(styleRaw) ? styleRaw : settings.store.defaultFormat;
        const unix = parseTimestampInput(rawTime);
        if (unix === null) {
          return { ok: false, reply_text: `Could not parse timestamp "${rawTime}".`, send_content: null };
        }
        const tag = `<t:${unix}:${style}>`;
        return { ok: true, reply_text: tag, send_content: tag };
      },
    );

    return () => {
      offRest();
      offCmd();
    };
  },
});
