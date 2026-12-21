import { OptionType, definePlugin, definePluginSettings, ui, type SunriseClient } from "@sunrise/sdk";

export const settings = definePluginSettings({
  showSeconds: {
    type: OptionType.BOOLEAN,
    title: "Show seconds",
    description: "Include seconds in formatted call duration.",
    default: true,
  },
  notifyOnLeave: {
    type: OptionType.BOOLEAN,
    title: "Summary notice on leave",
    description: "Display total call duration toast when disconnecting from voice.",
    default: false,
  },
});

export function formatDuration(elapsedMs: number, showSeconds = true): string {
  const totalSec = Math.max(0, Math.floor(elapsedMs / 1000));
  const hours = Math.floor(totalSec / 3600);
  const minutes = Math.floor((totalSec % 3600) / 60);
  const seconds = totalSec % 60;
  const pad = (n: number) => String(n).padStart(2, "0");
  if (!showSeconds) {
    return hours > 0 ? `${hours}h ${minutes}m` : `${minutes}m`;
  }
  return hours > 0 ? `${hours}:${pad(minutes)}:${pad(seconds)}` : `${pad(minutes)}:${pad(seconds)}`;
}

let activeChannelId: string | null = null;
let joinedAtMs: number | null = null;

export function getActiveCallState(): { channelId: string | null; joinedAtMs: number | null } {
  return { channelId: activeChannelId, joinedAtMs };
}

export default definePlugin({
  id: "call-timer",
  name: "CallTimer",
  version: "1.0.0",
  description: "Tracks how long you have been connected to a voice channel and renders a live duration pill.",
  authors: ["Sunrise"],
  permissions: ["GATEWAY_LISTEN", "STORE_READ", "UI_SLOTS", "COMMANDS"],
  subscribedEvents: ["VOICE_STATE_UPDATE"],
  settings,

  start(ctx) {
    activeChannelId = null;
    joinedAtMs = null;

    const renderPanel = (client: SunriseClient, channelId: string, nowMs: number) => {
      if (joinedAtMs === null) return;
      const elapsed = Math.max(0, nowMs - joinedAtMs);
      const formatted = formatDuration(elapsed, settings.store.showSeconds);
      client.meta.set(channelId, "callDuration", formatted);
      client.slots.mount(
        "user_area.panel",
        channelId,
        ui.row(
          {
            classes: ["call-timer-pill"],
            style: { gap: 6, padding: [3, 8], radius: 6, bg: "rgba(35, 165, 90, 0.16)" },
          },
          ui.icon("phone"),
          ui.text(`Connected ${formatted}`, { style: { fg: "#43d17a", font_size: 12, font_weight: 600 } }),
        ),
        { intrinsicSize: { height: 24 }, scrollPolicy: "Reserve" },
      );
    };

    const offVoice = ctx.gateway.on("VOICE_STATE_UPDATE", (payload) => {
      const selfId = ctx.store.currentUserId();
      const userId = String(payload.user_id ?? "");
      if (!selfId || userId !== selfId) return null;

      const nextChannel = payload.channel_id ? String(payload.channel_id) : null;
      const now = Date.now();
      if (nextChannel && nextChannel !== activeChannelId) {
        activeChannelId = nextChannel;
        joinedAtMs = now;
        renderPanel(ctx, nextChannel, now);
      } else if (!nextChannel && activeChannelId) {
        const duration = joinedAtMs !== null ? formatDuration(now - joinedAtMs, settings.store.showSeconds) : "00:00";
        if (settings.store.notifyOnLeave) {
          ctx.notices.info(`Call ended after ${duration}.`, 3500);
        }
        ctx.meta.remove(activeChannelId, "callDuration");
        activeChannelId = null;
        joinedAtMs = null;
        ctx.slots.unmount("user_area.panel");
      }
      return null;
    });

    const offCmd = ctx.commands.register(
      {
        name: "calltimer",
        description: "Show elapsed duration of the active voice call.",
        options: [],
      },
      () => {
        if (!activeChannelId || joinedAtMs === null) {
          return { ok: true, reply_text: "Not currently in a voice channel.", send_content: null };
        }
        const formatted = formatDuration(Date.now() - joinedAtMs, settings.store.showSeconds);
        renderPanel(ctx, activeChannelId, Date.now());
        return {
          ok: true,
          reply_text: `Active call in ${activeChannelId}: ${formatted}`,
          send_content: null,
        };
      },
    );

    return () => {
      offVoice();
      offCmd();
      activeChannelId = null;
      joinedAtMs = null;
      ctx.slots.unmount("user_area.panel");
    };
  },
});
