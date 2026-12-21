import { OptionType, definePlugin, definePluginSettings, ui, type ActivityRecord, type SunriseClient } from "@sunrise/sdk";

export const settings = definePluginSettings({
  showControls: {
    type: OptionType.BOOLEAN,
    title: "Show playback buttons",
    description: "Render previous, play/pause, and next controls in the user area panel.",
    default: true,
  },
  spotifyApiToken: {
    type: OptionType.SECRET,
    title: "Optional Spotify token",
    description: "Optional user-supplied Spotify Connect OAuth token stored in the OS vault.",
    default: "",
  },
});

export interface SpotifyTrack {
  title: string;
  artist: string;
  startMs: number | null;
  endMs: number | null;
}

const TOKEN_SECRET_KEY = "spotify.token";

export function extractSpotifyTrack(activities: ActivityRecord[]): SpotifyTrack | null {
  const act = activities.find(
    (a) => a.name.toLowerCase() === "spotify" || a.activity_type === 2,
  );
  if (!act || (!act.details && !act.state)) return null;
  return {
    title: act.details ?? "Unknown Track",
    artist: act.state ?? "Unknown Artist",
    startMs: act.start_ms,
    endMs: act.end_ms,
  };
}

function sendSpotifyControl(ctx: SunriseClient, action: "previous" | "next" | "play" | "pause"): void {
  const token = ctx.secrets.get(TOKEN_SECRET_KEY);
  if (!token) {
    ctx.notices.info(`Spotify control "${action}" queued (no API token configured).`, 2500);
    return;
  }
  const pathMap: Record<string, { method: string; url: string }> = {
    previous: { method: "POST", url: "https://api.spotify.com/v1/me/player/previous" },
    next: { method: "POST", url: "https://api.spotify.com/v1/me/player/next" },
    play: { method: "PUT", url: "https://api.spotify.com/v1/me/player/play" },
    pause: { method: "PUT", url: "https://api.spotify.com/v1/me/player/pause" },
  };
  const target = pathMap[action];
  ctx.fetch(target.url, {
    method: target.method,
    headers: { Authorization: `Bearer ${token}` },
  });
}

export default definePlugin({
  id: "spotify-controls",
  name: "SpotifyControls",
  version: "1.0.0",
  description: "Shows the active Spotify track and compact playback controls inside the user area panel.",
  authors: ["Sunrise"],
  permissions: ["GATEWAY_LISTEN", "STORE_READ", "UI_SLOTS", "STORAGE_SECRETS", "EXTERNAL_FETCH"],
  subscribedEvents: ["PRESENCE_UPDATE"],
  settings,

  start(ctx) {
    let paused = false;
    let currentTrack: SpotifyTrack | null = null;

    const mountPanel = (client: SunriseClient, track: SpotifyTrack | null) => {
      if (!track) {
        client.slots.unmount("user_area.panel");
        return;
      }
      const durationLabel =
        track.startMs !== null && track.endMs !== null && track.endMs > track.startMs
          ? `${Math.floor((track.endMs - track.startMs) / 60000)}:${String(Math.floor(((track.endMs - track.startMs) % 60000) / 1000)).padStart(2, "0")}`
          : "";
      const children = [
        ui.row(
          { style: { gap: 6 } },
          ui.icon("music"),
          ui.column(
            { style: { gap: 1 } },
            ui.text(track.title, { style: { fg: "#f2f4f8", font_size: 12, font_weight: 600 } }),
            ui.text(durationLabel ? `${track.artist} · ${durationLabel}` : track.artist, {
              style: { fg: "#9ea8be", font_size: 11 },
            }),
          ),
        ),
      ];
      if (settings.store.showControls) {
        children.push(
          ui.row(
            { classes: ["spotify-controls-row"], style: { gap: 6 } },
            ui.button("Prev", {
              variant: "secondary",
              onClick: () => sendSpotifyControl(client, "previous"),
            }),
            ui.button(paused ? "Play" : "Pause", {
              variant: "primary",
              onClick: () => {
                paused = !paused;
                sendSpotifyControl(client, paused ? "pause" : "play");
                mountPanel(client, currentTrack);
              },
            }),
            ui.button("Next", {
              variant: "secondary",
              onClick: () => sendSpotifyControl(client, "next"),
            }),
          ),
        );
      }
      client.slots.mount(
        "user_area.panel",
        "0",
        ui.column(
          {
            classes: ["spotify-controls-panel"],
            style: { gap: 6, padding: 8, radius: 8, bg: "rgba(24, 27, 34, 0.94)", border_width: 1, border_color: "#2b3242" },
          },
          ...children,
        ),
        { intrinsicSize: { height: settings.store.showControls ? 76 : 44 }, scrollPolicy: "Reserve" },
      );
    };

    const seed = () => {
      const selfId = ctx.store.currentUserId();
      if (!selfId) return;
      const presence = ctx.store.getPresence(selfId);
      if (presence) {
        currentTrack = extractSpotifyTrack(presence.activities);
        mountPanel(ctx, currentTrack);
      }
    };
    seed();

    const offPresence = ctx.gateway.on("PRESENCE_UPDATE", (payload) => {
      const selfId = ctx.store.currentUserId();
      const userId = String(payload.user?.id ?? "");
      if (!selfId || userId !== selfId) return null;
      const activities: ActivityRecord[] = Array.isArray(payload.activities) ? payload.activities : [];
      currentTrack = extractSpotifyTrack(activities);
      mountPanel(ctx, currentTrack);
      return null;
    });

    return () => {
      offPresence();
      ctx.slots.unmount("user_area.panel");
    };
  },

  onSettingChange(key, value, ctx) {
    if (key === "spotifyApiToken" && typeof value === "string") {
      if (value) {
        ctx.secrets.set(TOKEN_SECRET_KEY, value);
      } else {
        ctx.secrets.delete(TOKEN_SECRET_KEY);
      }
    }
  },
});
