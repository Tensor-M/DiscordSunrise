import { OptionType, definePlugin, definePluginSettings } from "@sunrise/sdk";

export const settings = definePluginSettings({
  cleanIncoming: {
    type: OptionType.BOOLEAN,
    title: "Clean incoming messages",
    description: "Strip tracking query parameters from received messages.",
    default: true,
  },
  cleanOutgoing: {
    type: OptionType.BOOLEAN,
    title: "Clean outgoing messages",
    description: "Strip tracking query parameters before sending messages.",
    default: true,
  },
  extraParams: {
    type: OptionType.STRING,
    title: "Additional query keys",
    description: "Comma-separated extra tracking parameters to remove.",
    default: "",
  },
});

const GLOBAL_TRACKER_PARAMS = new Set([
  "fbclid",
  "gclid",
  "gclsrc",
  "dclid",
  "msclkid",
  "mc_cid",
  "mc_eid",
  "yclid",
  "igshid",
  "igsh",
  "si",
  "ref",
  "ref_src",
  "ref_url",
  "spm",
  "vero_conv",
  "vero_id",
  "mkt_tok",
  "oly_anon_id",
  "oly_enc_id",
  "_ga",
  "_gl",
  "_hsenc",
  "_hsmi",
  "sc_cid",
  "nr_email_referer",
  "wickedid",
  "twclid",
  "s_kwcid",
]);

const HOST_PARAMS: { match: RegExp; params: Set<string> }[] = [
  { match: /(^|\.)(twitter\.com|x\.com)$/i, params: new Set(["s", "t"]) },
  { match: /(^|\.)youtube\.com$|(^|\.)youtu\.be$/i, params: new Set(["feature", "pp", "kw"]) },
  { match: /(^|\.)spotify\.com$/i, params: new Set(["pt", "nd", "context"]) },
  { match: /(^|\.)amazon\./i, params: new Set(["tag", "linkCode", "camp", "creative", "ref_"]) },
  { match: /(^|\.)reddit\.com$/i, params: new Set(["share_id", "context"]) },
];

const URL_RE = /https?:\/\/[^\s<>()]+/gi;
const MESSAGE_SEND_RE = /\/channels\/\d+\/messages(?:\/\d+)?(?:\?|$)/i;

function isTrackerKey(hostname: string, key: string, extras: Set<string>): boolean {
  const lower = key.toLowerCase();
  if (lower.startsWith("utm_") || lower.startsWith("ga_") || lower.startsWith("mtm_")) return true;
  if (GLOBAL_TRACKER_PARAMS.has(lower) || extras.has(lower)) return true;
  for (const rule of HOST_PARAMS) {
    if (rule.match.test(hostname) && rule.params.has(lower)) return true;
  }
  return false;
}

export function cleanSingleUrl(rawUrl: string, extraList = ""): string {
  const trailingMatch = rawUrl.match(/[.,!?;:'")\]]+$/);
  const trailing = trailingMatch ? trailingMatch[0] : "";
  const candidate = trailing ? rawUrl.slice(0, rawUrl.length - trailing.length) : rawUrl;
  const qIndex = candidate.indexOf("?");
  if (qIndex < 0) return rawUrl;

  const hashIndex = candidate.indexOf("#", qIndex);
  const base = candidate.slice(0, qIndex);
  const query = hashIndex >= 0 ? candidate.slice(qIndex + 1, hashIndex) : candidate.slice(qIndex + 1);
  const hash = hashIndex >= 0 ? candidate.slice(hashIndex) : "";

  const hostMatch = base.match(/^https?:\/\/([^/:?#]+)/i);
  const hostname = hostMatch ? hostMatch[1].toLowerCase() : "";

  const extras = new Set(
    extraList
      .split(",")
      .map((s) => s.trim().toLowerCase())
      .filter(Boolean),
  );

  const kept: string[] = [];
  for (const part of query.split("&")) {
    if (!part) continue;
    const eqIdx = part.indexOf("=");
    const rawKey = eqIdx >= 0 ? part.slice(0, eqIdx) : part;
    let key = rawKey;
    try {
      key = decodeURIComponent(rawKey);
    } catch {
      key = rawKey;
    }
    if (!isTrackerKey(hostname, key, extras)) {
      kept.push(part);
    }
  }

  const rebuilt = kept.length > 0 ? `${base}?${kept.join("&")}${hash}` : `${base}${hash}`;
  return rebuilt + trailing;
}

export function cleanTextUrls(text: string, extraList = ""): { text: string; changed: boolean } {
  let changed = false;
  const updated = text.replace(URL_RE, (match) => {
    const cleaned = cleanSingleUrl(match, extraList);
    if (cleaned !== match) changed = true;
    return cleaned;
  });
  return { text: updated, changed };
}

export default definePlugin({
  id: "clear-urls",
  name: "ClearURLs",
  version: "1.0.0",
  description: "Removes tracking query parameters from incoming and outgoing links.",
  authors: ["Sunrise"],
  permissions: ["GATEWAY_LISTEN", "GATEWAY_MUTATE", "REST_INTERCEPT", "COMMANDS"],
  subscribedEvents: ["MESSAGE_CREATE", "MESSAGE_UPDATE"],
  settings,

  start(ctx) {
    const handleIncoming = (payload: Record<string, any>) => {
      if (!settings.store.cleanIncoming || typeof payload.content !== "string") return null;
      const result = cleanTextUrls(payload.content, settings.store.extraParams);
      if (!result.changed) return null;
      return { MutateJson: JSON.stringify({ ...payload, content: result.text }) };
    };

    const offCreate = ctx.gateway.on("MESSAGE_CREATE", handleIncoming);
    const offUpdate = ctx.gateway.on("MESSAGE_UPDATE", handleIncoming);

    const offRest = ctx.rest.onRequest((req) => {
      if (!settings.store.cleanOutgoing) return null;
      const method = req.method.toUpperCase();
      if ((method !== "POST" && method !== "PATCH") || !MESSAGE_SEND_RE.test(req.path) || !req.body) {
        return null;
      }
      try {
        const parsed = JSON.parse(req.body) as Record<string, any>;
        if (typeof parsed.content !== "string") return null;
        const result = cleanTextUrls(parsed.content, settings.store.extraParams);
        if (!result.changed) return null;
        return { ...req, body: JSON.stringify({ ...parsed, content: result.text }) };
      } catch {
        return null;
      }
    });

    const offCmd = ctx.commands.register(
      {
        name: "clearurls",
        description: "Strip tracking parameters from a URL or message text.",
        options: [
          {
            name: "text",
            description: "URL or text containing links",
            option_type: "String",
            required: true,
          },
        ],
      },
      (_inv, args) => {
        const input = typeof args.text === "string" ? args.text : "";
        const result = cleanTextUrls(input, settings.store.extraParams);
        return {
          ok: true,
          reply_text: result.changed ? `Cleaned: ${result.text}` : "No tracking parameters found.",
          send_content: null,
        };
      },
    );

    return () => {
      offCreate();
      offUpdate();
      offRest();
      offCmd();
    };
  },
});
