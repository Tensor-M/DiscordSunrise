import { OptionType, definePlugin, definePluginSettings, expr, ui, type SunriseClient } from "@sunrise/sdk";

export const settings = definePluginSettings({
  endpoint: {
    type: OptionType.STRING,
    title: "PronounDB API endpoint",
    description: "Lookup endpoint returning sets of pronoun codes per Discord user ID.",
    default: "https://pronoundb.org/api/v2/lookup",
  },
  showInProfiles: {
    type: OptionType.BOOLEAN,
    title: "Show on profiles",
    description: "Also display resolved pronouns inside profile badges.",
    default: true,
  },
});

const PRONOUN_MAP: Record<string, string> = {
  he: "he/him",
  him: "he/him",
  she: "she/her",
  her: "she/her",
  they: "they/them",
  them: "they/them",
  it: "it/its",
  its: "it/its",
  any: "any pronouns",
  ask: "ask me",
  avoid: "avoid pronouns",
  other: "other",
};

const CACHE_PREFIX = "pdb:u:";
const CACHE_TTL_SECS = 86_400;

export function formatPronounSets(sets: unknown): string | null {
  if (!sets || typeof sets !== "object") return null;
  const en = (sets as Record<string, unknown>).en;
  if (!Array.isArray(en) || en.length === 0) return null;
  const mapped: string[] = [];
  for (const code of en) {
    if (typeof code !== "string") continue;
    const label = PRONOUN_MAP[code] ?? code;
    if (!mapped.includes(label)) mapped.push(label);
  }
  if (mapped.length === 0) return null;
  if (mapped.length === 1) return mapped[0];
  return mapped
    .map((entry) => entry.split("/")[0])
    .join("/");
}

export async function lookupPronouns(ctx: SunriseClient, userId: string): Promise<string | null> {
  const cached = ctx.storage.get<string>(`${CACHE_PREFIX}${userId}`);
  if (cached) return cached;

  const url = `${settings.store.endpoint}?platform=discord&ids=${encodeURIComponent(userId)}`;
  try {
    const resp = await ctx.fetch(url);
    if (resp.status < 200 || resp.status >= 300) return null;
    const data = JSON.parse(resp.body) as Record<string, { sets?: unknown }>;
    const formatted = formatPronounSets(data[userId]?.sets);
    if (formatted) {
      ctx.storage.set(`${CACHE_PREFIX}${userId}`, formatted, CACHE_TTL_SECS);
    }
    return formatted;
  } catch {
    return null;
  }
}

export default definePlugin({
  id: "pronoun-db",
  name: "PronounDB",
  version: "1.0.0",
  description: "Displays user pronouns beside usernames and on profiles using cached PronounDB lookups.",
  authors: ["Sunrise"],
  permissions: ["GATEWAY_LISTEN", "EXTERNAL_FETCH", "UI_SLOTS", "STORAGE_KV"],
  subscribedEvents: ["MESSAGE_CREATE"],
  settings,

  start(ctx) {
    const lookups = new Map<string, Promise<string | null>>();
    const activeRuleIds: string[] = [];
    let isRunning = true;

    const pronounsOf = async (userId: string): Promise<string | null> => {
      const known = ctx.meta.get<string>(userId, "pronouns");
      if (known) return known;
      const running = lookups.get(userId) ?? lookupPronouns(ctx, userId);
      lookups.set(userId, running);
      try {
        return await running;
      } finally {
        lookups.delete(userId);
      }
    };

    const showPronouns = async (userId: string, msgId: string) => {
      const pronouns = await pronounsOf(userId);
      if (!pronouns || !isRunning) return;
      ctx.meta.set(userId, "pronouns", pronouns);
      ctx.meta.set(msgId, "pronouns", pronouns);
      const ruleId = `pdb-${msgId}`;
      ctx.gui.append(
        `#username-badges-${msgId}`,
        ui.badge(pronouns, {
          classes: ["pronoundb-badge"],
          style: { fg: "var(--text-muted)", font_size: 10, padding: [1, 4], radius: 4 },
        }),
        ruleId,
      );
      activeRuleIds.push(ruleId);
      while (activeRuleIds.length > 128) {
        const evicted = activeRuleIds.shift();
        if (evicted) ctx.gui.removeRule(evicted);
      }
    };

    const offBadges = ctx.slots.mountTemplate("username.badges", {
      when: expr.meta("pronouns"),
      badgeText: expr.meta("pronouns"),
      fg: expr.const("var(--text-muted)"),
      classes: ["pronoundb-badge"],
      style: { font_size: 10, padding: [1, 4], radius: 4 },
    });

    const offProfile = ctx.slots.mountTemplate("profile.badge", {
      when: expr.and(expr.setting("showInProfiles"), expr.meta("pronouns")),
      badgeText: expr.meta("pronouns"),
      classes: ["pronoundb-profile-badge"],
    });

    const offCreate = ctx.gateway.on("MESSAGE_CREATE", (payload) => {
      const userId = payload.author?.id ? String(payload.author.id) : "";
      const msgId = payload.id ? String(payload.id) : "";
      if (!userId || payload.author?.bot || !msgId) return null;
      void showPronouns(userId, msgId);
      return null;
    });

    return () => {
      isRunning = false;
      offBadges();
      offProfile();
      offCreate();
      for (const id of activeRuleIds) ctx.gui.removeRule(id);
      ctx.meta.clear();
    };
  },
});
