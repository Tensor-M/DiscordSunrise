import { OptionType, definePlugin, definePluginSettings, ui, type SunriseClient } from "@sunrise/sdk";

export const settings = definePluginSettings({
  ignoreSelf: {
    type: OptionType.BOOLEAN,
    title: "Ignore self",
    description: "Hide your own typing indicator in channel rows.",
    default: true,
  },
  maxVisibleNames: {
    type: OptionType.SLIDER,
    title: "Max names shown",
    description: "Show a numeric summary beyond this many typing users.",
    default: 2,
    min: 1,
    max: 5,
    step: 1,
  },
});

const TYPING_TTL_MS = 10_000;

export default definePlugin({
  id: "typing-indicator",
  name: "TypingIndicator",
  version: "1.0.0",
  description: "Displays live typing indicators on channel list rows using TYPING_START events.",
  authors: ["Sunrise"],
  permissions: ["GATEWAY_LISTEN", "STORE_READ", "UI_SLOTS"],
  subscribedEvents: ["TYPING_START", "MESSAGE_CREATE"],
  settings,

  start(ctx) {
    const channelTypers = new Map<string, Map<string, number>>();

    const renderChannel = (client: SunriseClient, channelId: string, nowMs: number) => {
      const map = channelTypers.get(channelId);
      if (!map) return;
      for (const [uid, expires] of map.entries()) {
        if (expires <= nowMs) map.delete(uid);
      }
      if (map.size === 0) {
        channelTypers.delete(channelId);
        client.meta.remove(channelId, "typingCount");
        client.slots.unmount("channel_list.decorator", channelId);
        return;
      }
      const ids = Array.from(map.keys());
      const maxNames = Math.max(1, Math.trunc(settings.store.maxVisibleNames));
      const names = ids.slice(0, maxNames).map((uid) => {
        const user = client.store.getUser(uid);
        return user?.global_name ?? user?.username ?? uid;
      });
      const label =
        ids.length > maxNames
          ? `${names.join(", ")} +${ids.length - maxNames} typing`
          : `${names.join(", ")} typing`;
      client.meta.set(channelId, "typingCount", ids.length);
      client.slots.mount(
        "channel_list.decorator",
        channelId,
        ui.badge(label, {
          classes: ["typing-indicator-pill"],
          style: { bg: "rgba(88, 101, 242, 0.22)", fg: "#a8bcff", font_size: 10, font_weight: 600 },
        }),
        { intrinsicSize: { height: 18 }, scrollPolicy: "Reserve" },
      );
    };

    const offTyping = ctx.gateway.on("TYPING_START", (payload) => {
      const channelId = String(payload.channel_id ?? "");
      const userId = String(payload.user_id ?? "");
      if (!channelId || !userId) return null;
      if (settings.store.ignoreSelf && userId === ctx.store.currentUserId()) return null;
      const now = Date.now();
      const map = channelTypers.get(channelId) ?? new Map<string, number>();
      map.set(userId, now + TYPING_TTL_MS);
      channelTypers.set(channelId, map);
      renderChannel(ctx, channelId, now);
      return null;
    });

    const offMessage = ctx.gateway.on("MESSAGE_CREATE", (payload) => {
      const channelId = String(payload.channel_id ?? "");
      const userId = String(payload.author?.id ?? "");
      if (!channelId || !userId) return null;
      const map = channelTypers.get(channelId);
      if (map && map.delete(userId)) {
        renderChannel(ctx, channelId, Date.now());
      }
      return null;
    });

    return () => {
      offTyping();
      offMessage();
      for (const channelId of channelTypers.keys()) {
        ctx.meta.remove(channelId, "typingCount");
      }
      channelTypers.clear();
      ctx.slots.unmount("channel_list.decorator");
    };
  },
});
