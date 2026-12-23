import { OptionType, definePlugin, definePluginSettings } from "@sunrise/sdk";

export interface ReplaceRule {
  find: string;
  replace: string;
  regex: boolean;
  caseSensitive: boolean;
  enabled: boolean;
}

export const settings = definePluginSettings({
  skipCodeBlocks: {
    type: OptionType.BOOLEAN,
    title: "Skip fenced code blocks",
    description: "Leave text inside triple-backtick code blocks untouched.",
    default: true,
  },
});

const RULES_KEY = "tr:rules";
const MESSAGE_SEND_RE = /\/channels\/\d+\/messages(?:\/\d+)?(?:\?|$)/i;

const DEFAULT_RULES: ReplaceRule[] = [
  { find: ":shrug:", replace: "¯\\_(ツ)_/¯", regex: false, caseSensitive: false, enabled: true },
  { find: ":tableflip:", replace: "(╯°□°）╯︵ ┻━┻", regex: false, caseSensitive: false, enabled: true },
];

function escapeRegExp(text: string): string {
  return text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function applyRulesToSegment(text: string, rules: ReplaceRule[]): string {
  let out = text;
  for (const rule of rules) {
    if (!rule.enabled || !rule.find) continue;
    const flags = rule.caseSensitive ? "g" : "gi";
    try {
      const re = rule.regex ? new RegExp(rule.find, flags) : new RegExp(escapeRegExp(rule.find), flags);
      out = out.replace(re, rule.replace);
    } catch {
      continue;
    }
  }
  return out;
}

export function applyTextReplacements(
  content: string,
  rules: ReplaceRule[],
  skipCodeBlocks = true,
): string {
  if (!skipCodeBlocks) return applyRulesToSegment(content, rules);
  const parts = content.split(/(```[\s\S]*?```)/g);
  return parts
    .map((part, idx) => (idx % 2 === 1 ? part : applyRulesToSegment(part, rules)))
    .join("");
}

export default definePlugin({
  id: "text-replace",
  name: "TextReplace",
  version: "1.0.1",
  description: "Applies configurable literal or regex text replacements to outgoing messages while skipping code blocks.",
  authors: ["Sunrise"],
  permissions: ["REST_INTERCEPT", "STORAGE_KV", "COMMANDS"],
  settings,

  start(ctx) {
    let rules = ctx.storage.get<ReplaceRule[]>(RULES_KEY) ?? DEFAULT_RULES.map((r) => ({ ...r }));

    const saveRules = () => {
      ctx.storage.set(RULES_KEY, rules);
    };

    const offRest = ctx.rest.onRequest((req) => {
      const method = req.method.toUpperCase();
      if ((method !== "POST" && method !== "PATCH") || !MESSAGE_SEND_RE.test(req.path) || !req.body) {
        return null;
      }
      try {
        const parsed = JSON.parse(req.body) as Record<string, any>;
        if (typeof parsed.content !== "string") return null;
        const next = applyTextReplacements(parsed.content, rules, settings.store.skipCodeBlocks);
        if (next === parsed.content) return null;
        return { ...req, body: JSON.stringify({ ...parsed, content: next }) };
      } catch {
        return null;
      }
    });

    const offCmd = ctx.commands.register(
      {
        name: "textreplace",
        description: "Manage outgoing text replacement rules.",
        options: [
          {
            name: "action",
            description: "What to do with the rules",
            option_type: "String",
            required: true,
            choices: [
              { name: "list", value: "list" },
              { name: "add", value: "add" },
              { name: "remove", value: "remove" },
            ],
          },
          { name: "find", description: "Pattern or literal to match", option_type: "String", required: false },
          { name: "replace", description: "Replacement string", option_type: "String", required: false },
          { name: "regex", description: "Treat find as regular expression", option_type: "Boolean", required: false },
        ],
      },
      (_inv, args) => {
        const action = typeof args.action === "string" ? args.action.toLowerCase() : "list";
        if (action === "add") {
          const find = typeof args.find === "string" ? args.find : "";
          const replace = typeof args.replace === "string" ? args.replace : "";
          if (!find) {
            return { ok: false, reply_text: "find pattern is required.", send_content: null };
          }
          rules.push({
            find,
            replace,
            regex: Boolean(args.regex),
            caseSensitive: false,
            enabled: true,
          });
          saveRules();
          return { ok: true, reply_text: `Added rule "${find}" -> "${replace}".`, send_content: null };
        }
        if (action === "remove") {
          const find = typeof args.find === "string" ? args.find : "";
          const before = rules.length;
          rules = rules.filter((r) => r.find !== find);
          saveRules();
          return { ok: true, reply_text: `Removed ${before - rules.length} rule(s).`, send_content: null };
        }
        const summary = rules.map((r) => `${r.find} -> ${r.replace} (${r.regex ? "regex" : "literal"})`).join("\n");
        return { ok: true, reply_text: summary || "No text replacement rules configured.", send_content: null };
      },
    );

    return () => {
      offRest();
      offCmd();
    };
  },
});
