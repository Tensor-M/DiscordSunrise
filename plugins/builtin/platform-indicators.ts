import { OptionType, definePlugin, definePluginSettings, expr, ui, type PresenceRecord, type SunriseClient } from "@sunrise/sdk";

export const settings = definePluginSettings({
  showInMemberList: {
    type: OptionType.BOOLEAN,
    title: "Show in member list",
    description: "Display desktop, mobile, and web platform badges next to member names.",
    default: true,
  },
  showInProfiles: {
    type: OptionType.BOOLEAN,
    title: "Show in profiles",
    description: "Display platform badges inside user profile badges.",
    default: true,
  },
});

const STATUS_COLORS: Record<string, string> = {
  online: "#23a55a",
  idle: "#f0b232",
  dnd: "#da373c",
  offline: "#80848e",
};

export function extractPlatforms(presence: PresenceRecord): { key: "desktop" | "mobile" | "web"; status: string }[] {
  const out: { key: "desktop" | "mobile" | "web"; status: string }[] = [];
  if (presence.desktop_status && presence.desktop_status !== "offline") {
    out.push({ key: "desktop", status: presence.desktop_status });
  }
  if (presence.mobile_status && presence.mobile_status !== "offline") {
    out.push({ key: "mobile", status: presence.mobile_status });
  }
  if (presence.web_status && presence.web_status !== "offline") {
    out.push({ key: "web", status: presence.web_status });
  }
  return out;
}

export default definePlugin({
  id: "platform-indicators",
  name: "PlatformIndicators",
  version: "1.0.0",
  description: "Shows desktop, mobile, and web online status indicators next to users.",
  authors: ["Sunrise"],
  permissions: ["GATEWAY_LISTEN", "STORE_READ", "UI_SLOTS"],
  subscribedEvents: ["PRESENCE_UPDATE"],
  settings,

  start(ctx) {
    const activeRuleIds: string[] = [];
    const syncPresence = (client: SunriseClient, userId: string, presence: PresenceRecord) => {
      const platforms = extractPlatforms(presence);
      if (platforms.length === 0) {
        client.meta.remove(userId, "platformLabel");
        client.gui.removeRule(`plat-${userId}`);
        return;
      }
      const label = platforms.map((p) => (p.key === "desktop" ? "D" : p.key === "mobile" ? "M" : "W")).join(" ");
      client.meta.set(userId, "platformLabel", label);
      client.meta.set(userId, "platformColor", STATUS_COLORS[platforms[0].status] ?? "#23a55a");
      if (settings.store.showInMemberList) {
        const badgeTree = ui.row(
          { classes: ["platform-indicators"], style: { gap: 3 } },
          ...platforms.map((p) =>
            ui.badge(p.key[0].toUpperCase(), {
              classes: [`platform-${p.key}`],
              style: { fg: STATUS_COLORS[p.status] ?? "#23a55a", font_size: 10, font_weight: 700 },
            }),
          ),
        );
        client.slots.mount("member_list.decorator", userId, badgeTree, {
          intrinsicSize: { width: platforms.length * 16, height: 16 },
          scrollPolicy: "Reserve",
        });
        const ruleId = `plat-${userId}`;
        client.gui.append(`#member-row-${userId}`, badgeTree, ruleId);
        if (!activeRuleIds.includes(ruleId)) activeRuleIds.push(ruleId);
        while (activeRuleIds.length > 128) {
          const evicted = activeRuleIds.shift();
          if (evicted) client.gui.removeRule(evicted);
        }
      }
    };

    const offTemplate = ctx.slots.mountTemplate("profile.badge", {
      when: expr.and(expr.setting("showInProfiles"), expr.meta("platformLabel")),
      badgeText: expr.meta("platformLabel"),
      fg: expr.meta("platformColor"),
      classes: ["platform-profile-badge"],
    });

    const offPresence = ctx.gateway.on("PRESENCE_UPDATE", (payload) => {
      const userId = String(payload.user?.id ?? "");
      if (!userId) return null;
      const clientStatus = payload.client_status ?? {};
      const record: PresenceRecord = {
        user_id: userId,
        guild_id: payload.guild_id ? String(payload.guild_id) : null,
        status: String(payload.status ?? "offline"),
        desktop_status: clientStatus.desktop ?? null,
        mobile_status: clientStatus.mobile ?? null,
        web_status: clientStatus.web ?? null,
        activities: Array.isArray(payload.activities) ? payload.activities : [],
      };
      syncPresence(ctx, userId, record);
      return null;
    });

    return () => {
      offTemplate();
      offPresence();
      for (const id of activeRuleIds) ctx.gui.removeRule(id);
      ctx.slots.unmount("member_list.decorator");
      ctx.meta.clear();
    };
  },
});
