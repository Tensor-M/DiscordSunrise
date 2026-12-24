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
const NEGATIVE_CACHE_TTL_SECS = 3_600;
const EMPTY_CACHE_SENTINEL = "";
const MAX_BATCH_SIZE = 50;
const BATCH_DELAY_MS = 50;
const MAX_SESSION_CACHE_ENTRIES = 4_096;

interface CachedEntry {
  value: string | null;
  expiresAt: number;
}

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

function readStorageCache(ctx: SunriseClient, userId: string): { hit: true; value: string | null } | { hit: false } {
  const cached = ctx.storage.get<string>(`${CACHE_PREFIX}${userId}`);
  if (cached === EMPTY_CACHE_SENTINEL) return { hit: true, value: null };
  if (typeof cached === "string") return { hit: true, value: cached };
  return { hit: false };
}

export async function lookupPronounsBatch(
  ctx: SunriseClient,
  userIds: string[],
): Promise<Map<string, string | null>> {
  const results = new Map<string, string | null>();
  const uncached: string[] = [];
  const seen = new Set<string>();

  for (const userId of userIds) {
    if (!userId || seen.has(userId)) continue;
    seen.add(userId);
    const cached = readStorageCache(ctx, userId);
    if (cached.hit) {
      results.set(userId, cached.value);
    } else {
      uncached.push(userId);
    }
  }

  for (let i = 0; i < uncached.length; i += MAX_BATCH_SIZE) {
    const chunk = uncached.slice(i, i + MAX_BATCH_SIZE);
    const idsParam = chunk.map((id) => encodeURIComponent(id)).join(",");
    const url = `${settings.store.endpoint}?platform=discord&ids=${idsParam}`;
    try {
      const resp = await ctx.fetch(url);
      if (resp.status < 200 || resp.status >= 300) continue;
      const parsed = JSON.parse(resp.body) as unknown;
      if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) continue;
      const data = parsed as Record<string, { sets?: unknown } | undefined>;
      for (const userId of chunk) {
        const formatted = formatPronounSets(data[userId]?.sets);
        if (formatted) {
          ctx.storage.set(`${CACHE_PREFIX}${userId}`, formatted, CACHE_TTL_SECS);
          results.set(userId, formatted);
        } else {
          ctx.storage.set(`${CACHE_PREFIX}${userId}`, EMPTY_CACHE_SENTINEL, NEGATIVE_CACHE_TTL_SECS);
          results.set(userId, null);
        }
      }
    } catch {
      // Transient network or parse error: skip negative caching so callers can retry later.
    }
  }

  return results;
}

export async function lookupPronouns(ctx: SunriseClient, userId: string): Promise<string | null> {
  const results = await lookupPronounsBatch(ctx, [userId]);
  return results.get(userId) ?? null;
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
    const sessionCache = new Map<string, CachedEntry>();
    const inFlight = new Map<string, Promise<string | null>>();
    const pendingBatch = new Map<string, (value: string | null) => void>();
    const activeRuleIds: string[] = [];
    let cancelFlushTimer: (() => void) | null = null;
    let isRunning = true;

    const writeSessionCache = (userId: string, value: string | null) => {
      const ttlSecs = value !== null ? CACHE_TTL_SECS : NEGATIVE_CACHE_TTL_SECS;
      sessionCache.delete(userId);
      sessionCache.set(userId, { value, expiresAt: Date.now() + ttlSecs * 1_000 });
      while (sessionCache.size > MAX_SESSION_CACHE_ENTRIES) {
        const oldest = sessionCache.keys().next().value;
        if (oldest === undefined) break;
        sessionCache.delete(oldest);
      }
    };

    const readSessionCache = (userId: string): { hit: true; value: string | null } | { hit: false } => {
      const entry = sessionCache.get(userId);
      if (!entry) return { hit: false };
      if (entry.expiresAt <= Date.now()) {
        sessionCache.delete(userId);
        return { hit: false };
      }
      return { hit: true, value: entry.value };
    };

    const flushBatch = async () => {
      if (!isRunning || pendingBatch.size === 0) return;
      const batch = Array.from(pendingBatch.entries());
      pendingBatch.clear();
      const userIds = batch.map(([userId]) => userId);

      let results = new Map<string, string | null>();
      try {
        results = await lookupPronounsBatch(ctx, userIds);
      } finally {
        for (const [userId, resolve] of batch) {
          inFlight.delete(userId);
          if (!isRunning) {
            resolve(null);
            continue;
          }
          if (results.has(userId)) {
            const value = results.get(userId) ?? null;
            writeSessionCache(userId, value);
            resolve(value);
          } else {
            resolve(null);
          }
        }
      }
    };

    const pronounsOf = (userId: string): Promise<string | null> => {
      const known = ctx.meta.get<string>(userId, "pronouns");
      if (known) return Promise.resolve(known);

      const sessionHit = readSessionCache(userId);
      if (sessionHit.hit) return Promise.resolve(sessionHit.value);

      const storageHit = readStorageCache(ctx, userId);
      if (storageHit.hit) {
        writeSessionCache(userId, storageHit.value);
        return Promise.resolve(storageHit.value);
      }

      const existing = inFlight.get(userId);
      if (existing) return existing;

      let resolveLookup!: (value: string | null) => void;
      const promise = new Promise<string | null>((resolve) => {
        resolveLookup = resolve;
      });
      inFlight.set(userId, promise);
      pendingBatch.set(userId, resolveLookup);

      if (pendingBatch.size >= MAX_BATCH_SIZE) {
        if (cancelFlushTimer) {
          cancelFlushTimer();
          cancelFlushTimer = null;
        }
        void flushBatch();
      } else if (!cancelFlushTimer) {
        cancelFlushTimer = ctx.timers.after(BATCH_DELAY_MS, () => {
          cancelFlushTimer = null;
          void flushBatch();
        });
      }

      return promise;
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
      if (cancelFlushTimer) {
        cancelFlushTimer();
        cancelFlushTimer = null;
      }
      for (const resolve of pendingBatch.values()) resolve(null);
      pendingBatch.clear();
      inFlight.clear();
      sessionCache.clear();
      offBadges();
      offProfile();
      offCreate();
      for (const id of activeRuleIds) ctx.gui.removeRule(id);
      activeRuleIds.length = 0;
      ctx.meta.clear();
    };
  },
});
