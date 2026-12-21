import {
  OptionType,
  definePlugin,
  definePluginSettings,
  expr,
  snowflakeDeltaMs,
  ui,
} from "@sunrise/sdk";

export const settings = definePluginSettings({
  thresholdSec: {
    type: OptionType.SLIDER,
    title: "Latency threshold (s)",
    description: "Only show latency pill when send delta meets or exceeds this threshold.",
    default: 2,
    min: 0.5,
    max: 15,
    step: 0.5,
  },
  showBots: {
    type: OptionType.BOOLEAN,
    title: "Include bot messages",
    description: "Compute send latency for messages sent by bot accounts.",
    default: false,
  },
  badgeColor: {
    type: OptionType.COLOR,
    title: "Badge color",
    description: "Foreground token or hex color for the inline latency pill.",
    default: "var(--text-muted)",
  },
});

const LATENCY_STYLE = `@layer plugin {
  .sunrise-latency-pill {
    font-size: 10px;
    padding: 0px 4px;
    border-radius: 4px;
    margin-left: 4px;
  }
}`;

const MAX_SANE_DELTA_MS = 300_000;

export function computeLatencyMs(nonce: unknown, messageId: unknown): number | null {
  if (nonce === null || nonce === undefined || messageId === null || messageId === undefined) {
    return null;
  }
  const nonceStr = String(nonce);
  const idStr = String(messageId);
  if (!/^\d{15,22}$/.test(nonceStr) || !/^\d{15,22}$/.test(idStr)) return null;
  const delta = snowflakeDeltaMs(nonceStr, idStr);
  if (delta === null || delta < 0 || delta > MAX_SANE_DELTA_MS) return null;
  return delta;
}

export default definePlugin({
  id: "message-latency",
  name: "MessageLatency",
  version: "1.0.0",
  description: "Displays message send latency beside timestamps using Path A2 templates with zero content mutation.",
  authors: ["Sunrise"],
  permissions: ["GATEWAY_LISTEN", "UI_SLOTS", "STYLESHEETS"],
  subscribedEvents: ["MESSAGE_CREATE"],
  settings,
  managedStyle: LATENCY_STYLE,

  start(ctx) {
    const activeRuleIds: string[] = [];
    const offCreate = ctx.gateway.on("MESSAGE_CREATE", (payload) => {
      if (!settings.store.showBots && payload.author?.bot) return null;
      const msgId = payload.id ? String(payload.id) : "";
      if (!msgId) return null;
      const deltaMs = computeLatencyMs(payload.nonce, msgId);
      if (deltaMs === null) return null;
      ctx.meta.set(msgId, "latencyMs", deltaMs);
      if (deltaMs >= Number(settings.store.thresholdSec) * 1000) {
        const ruleId = `mlat-${msgId}`;
        ctx.gui.append(
          `#message-time-${msgId}`,
          ui.badge(`+${(deltaMs / 1000).toFixed(1)}s`, {
            classes: ["sunrise-latency-pill"],
            style: { fg: settings.store.badgeColor, font_size: 10, padding: [0, 4], radius: 4 },
          }),
          ruleId,
        );
        activeRuleIds.push(ruleId);
        while (activeRuleIds.length > 128) {
          const evicted = activeRuleIds.shift();
          if (evicted) ctx.gui.removeRule(evicted);
        }
      }
      return null;
    });

    const offSlot = ctx.slots.mountTemplate("message.time", {
      when: expr.gte(expr.meta("latencyMs"), expr.mul(expr.setting("thresholdSec"), 1000)),
      badgeText: expr.formatDecimal(expr.div(expr.meta("latencyMs"), 1000), 1, "s"),
      fg: expr.setting("badgeColor"),
      classes: ["sunrise-latency-pill"],
      style: { font_size: 10, padding: [0, 4], radius: 4 },
    });

    return () => {
      offCreate();
      offSlot();
      for (const id of activeRuleIds) ctx.gui.removeRule(id);
      ctx.meta.clear();
    };
  },
});
