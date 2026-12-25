import {
  OptionType,
  allocateHandlerId,
  definePlugin,
  definePluginSettings,
  ui,
  type HandlerId,
  type MediaState,
  type RepeatMode,
  type SunriseClient,
  type UiEvent,
  type VNode,
} from "@sunrise/sdk";

export const settings = definePluginSettings({
  showWhilePaused: {
    type: OptionType.BOOLEAN,
    title: "Show while paused",
    description: "Keeps the player there while the music is paused, for as long as Spotify is open.",
    default: true,
  },
});

const PLACE = "#user-panels";
const COVER_SIZE = 48;
const BUTTON_PADDING = 4;
const LINED_UP = {
  left: { top: 0, right: 0, bottom: 0, left: -BUTTON_PADDING },
  right: { top: 0, right: -BUTTON_PADDING, bottom: 0, left: 0 },
};

const icon = (paths: string) =>
  `<svg xmlns="http://www.w3.org/2000/svg" fill="none" viewBox="0 0 24 24" width="24" height="24">${paths}</svg>`;
const lines = (paths: string) =>
  icon(`<g stroke="#000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">${paths}</g>`);

const NEXT_PATH =
  '<path fill="#000" d="M5 5.3c0-1.2 1.32-1.92 2.33-1.27L16.5 9.93V5A1.25 1.25 0 0 1 19 5v14a1.25 1.25 0 0 1-2.5 0v-4.93l-9.17 5.9C6.32 20.62 5 19.9 5 18.7V5.3Z"/>';
const REPEAT_PATHS =
  '<path d="m17 3 3 3-3 3M4 11V9.5A3.5 3.5 0 0 1 7.5 6H20M7 21l-3-3 3-3M20 13v1.5a3.5 3.5 0 0 1-3.5 3.5H4"/>';

const ICONS = {
  next: icon(NEXT_PATH),
  previous: icon(`<g transform="matrix(-1 0 0 1 24 0)">${NEXT_PATH}</g>`),
  shuffle: lines(
    '<path d="M3 7h2.6c1.5 0 2.9.75 3.73 2l3.34 6c.83 1.25 2.23 2 3.73 2H20M3 17h2.6c1.5 0 2.9-.75 3.73-2l.4-.7M12.27 9.7l.4-.7C13.5 7.75 14.9 7 16.4 7H20M17.5 4l3 3-3 3M17.5 14l3 3-3 3"/>',
  ),
  repeat: lines(REPEAT_PATHS),
  "repeat-one": lines(`${REPEAT_PATHS}<path d="m11 10.8 1.5-1v4.4"/>`),
};
type OwnIcon = keyof typeof ICONS;

const NEXT_REPEAT: Record<RepeatMode, { mode: RepeatMode; tooltip: string }> = {
  off: { mode: "all", tooltip: "Repeat" },
  all: { mode: "one", tooltip: "Repeat This Song" },
  one: { mode: "off", tooltip: "Turn Off Repeat" },
};

const NO_CAPABILITIES = { play: false, next: false, previous: false, seek: false };

function nextRepeat(repeat: RepeatMode | string | null | undefined): { mode: RepeatMode; tooltip: string } {
  if (typeof repeat === "string" && Object.hasOwn(NEXT_REPEAT, repeat)) {
    return NEXT_REPEAT[repeat as RepeatMode];
  }
  return NEXT_REPEAT.off;
}

interface Player {
  update(): void;
  stop(): void;
}

let player: Player | null = null;

function startPlayer(ctx: SunriseClient): Player {
  const { media } = ctx;
  const icons = Object.fromEntries(
    Object.entries(ICONS).map(([name, svg]) => [name, ctx.gui.registerSvgIcon(name, svg)]),
  ) as Record<OwnIcon, string>;
  let song: MediaState | null = null;
  let volumeBeforeMute = 0.5;
  let remove: (() => void) | null = null;

  const handle = (run: (event: UiEvent) => void): HandlerId => {
    const id = allocateHandlerId();
    ctx.slots.onEvent(id, run);
    return id;
  };
  const withNumber = (run: (value: number) => void) =>
    handle((event) => {
      if (typeof event === "object" && "Slider" in event) run(event.Slider);
    });
  const on = {
    open: handle(() => media.open("spotify")),
    previous: handle(() => media.previous("spotify")),
    playOrPause: handle(() => (song?.playing ? media.pause("spotify") : media.play("spotify"))),
    next: handle(() => media.next("spotify")),
    seek: withNumber((ms) => media.seek("spotify", ms)),
    shuffle: handle(() => media.setShuffle("spotify", !song?.shuffle)),
    repeat: handle(() => media.setRepeat("spotify", nextRepeat(song?.repeat).mode)),
    volume: withNumber((percent) => media.setVolume("spotify", percent / 100)),
    mute: handle(() => {
      const volume = song?.volume ?? 0;
      if (volume > 0) volumeBeforeMute = volume;
      media.setVolume("spotify", volume > 0 ? 0 : volumeBeforeMute);
    }),
  };

  const update = () => {
    if (song && (song.playing || settings.store.showWhilePaused)) {
      remove = ctx.gui.prepend(PLACE, drawPlayer(song, on, icons), "player");
    } else {
      remove?.();
      remove = null;
    }
  };
  const stopWatching = media.onChange("spotify", (state) => {
    song = state;
    update();
  });
  song = media.current("spotify");
  update();

  return {
    update,
    stop() {
      stopWatching();
      remove?.();
    },
  };
}

interface ButtonOptions {
  name: string;
  icon: string;
  tooltip: string;
  onClick: HandlerId;
  disabled?: boolean;
  isOn?: boolean;
}

function iconButton(size: number, height: number, options: ButtonOptions): VNode {
  return ui.row(
    {
      key: options.name,
      tooltip: options.tooltip,
      onClick: options.disabled ? undefined : options.onClick,
      disabled: options.disabled,
      style: {
        width: size + 2 * BUTTON_PADDING,
        height,
        radius: 4,
        flexShrink: 0,
        alignItems: "center",
        justifyContent: "center",
        fg: options.isOn ? "text_brand" : "interactive_text_default",
        hover: {
          bg: "interactive_background_hover",
          fg: options.isOn ? "text_brand" : "interactive_text_hover",
        },
      },
    },
    ui.icon(options.icon, { style: { width: size } }),
  );
}

function drawPlayer(
  song: MediaState,
  on: Record<string, HandlerId>,
  icons: Record<OwnIcon, string>,
): VNode {
  const can = song.can ?? NO_CAPABILITIES;
  const { volume } = song;
  const fill = { flexGrow: 1, flexShrink: 1, minWidth: 0 };

  const cover = ui.row(
    {
      key: "cover",
      tooltip: "Open Spotify",
      onClick: on.open,
      style: {
        width: COVER_SIZE,
        height: COVER_SIZE,
        radius: 4,
        flexShrink: 0,
        alignItems: "center",
        justifyContent: "center",
        bg: "background_surface_highest",
      },
    },
    song.cover
      ? ui.image(song.cover, COVER_SIZE, COVER_SIZE, { style: { radius: 4 } })
      : ui.icon("Music", { style: { width: 24, fg: "icon_muted" } }),
  );

  const title = ui.text(song.title, {
    key: "title",
    tooltip: song.title,
    onClick: on.open,
    style: { fontSize: 14, fontWeight: 600, fg: "text_strong", overflow: "ellipsis" },
  });
  const hasExtras = song.shuffle !== null || song.repeat !== null || volume !== null;
  const artist = ui.text(song.artist, {
    style: {
      height: 16,
      fontSize: 12,
      fg: "text_subtle",
      overflow: "ellipsis",
      showOnHover: hasExtras ? false : undefined,
    },
  });
  const extras = ui.row(
    { style: { height: 16, margin: LINED_UP.left, alignItems: "center", showOnHover: true } },
    song.shuffle !== null &&
      iconButton(14, 16, {
        name: "shuffle",
        icon: icons.shuffle,
        tooltip: song.shuffle ? "Turn Off Shuffle" : "Shuffle",
        onClick: on.shuffle,
        isOn: song.shuffle,
      }),
    song.repeat !== null &&
      iconButton(14, 16, {
        name: "repeat",
        icon: song.repeat === "one" ? icons["repeat-one"] : icons.repeat,
        tooltip: nextRepeat(song.repeat).tooltip,
        onClick: on.repeat,
        isOn: song.repeat !== "off",
      }),
    volume !== null &&
      iconButton(14, 16, {
        name: "mute",
        icon: volume === 0 ? "VoiceX" : volume < 0.5 ? "VoiceLow" : "VoiceNormal",
        tooltip: volume === 0 ? "Unmute" : "Mute",
        onClick: on.mute,
      }),
    volume !== null &&
      ui.row(
        { style: { ...fill, maxWidth: 96, margin: [0, 4] } },
        ui.slider({
          key: "volume",
          value: Math.round(volume * 100),
          min: 0,
          max: 100,
          onChange: on.volume,
          style: { height: 4, fg: "interactive_text_active" },
        }),
      ),
  );

  const controls = ui.row(
    { style: { margin: LINED_UP.right, flexShrink: 0 } },
    iconButton(20, 28, {
      name: "previous",
      icon: icons.previous,
      tooltip: "Previous",
      onClick: on.previous,
      disabled: !can.previous,
    }),
    iconButton(20, 28, {
      name: "play",
      icon: song.playing ? "Pause" : "Play",
      tooltip: song.playing ? "Pause" : "Play",
      onClick: on.playOrPause,
      disabled: !can.play,
    }),
    iconButton(20, 28, {
      name: "next",
      icon: icons.next,
      tooltip: "Next",
      onClick: on.next,
      disabled: !can.next,
    }),
  );

  const timeStyle = { fontSize: 10, fg: "text_muted", flexShrink: 0 };
  const clock = {
    from: song.position_ms,
    at: song.at_ms,
    to: song.duration_ms,
    running: song.playing,
    rate: song.rate,
  };
  const time = ui.row(
    { style: { gap: 6, alignItems: "center" } },
    ui.clock({ ...clock, style: timeStyle }),
    ui.row(
      { style: fill },
      ui.timeBar({
        ...clock,
        key: "time",
        length: song.duration_ms,
        onSeek: can.seek ? on.seek : undefined,
        style: { height: 4, fg: "interactive_text_active" },
      }),
    ),
    ui.clock({ from: song.duration_ms, running: false, style: timeStyle }),
  );

  return ui.column(
    { key: "player", style: { hover: {} } },
    ui.row(
      { style: { padding: 8, gap: 8, alignItems: "center" } },
      cover,
      ui.column(
        { style: fill },
        ui.row(
          { style: { gap: 4, alignItems: "center" } },
          ui.column({ style: fill }, title, artist, hasExtras && extras),
          controls,
        ),
        song.duration_ms > 0 && time,
      ),
    ),
    ui.divider(),
  );
}

export default definePlugin({
  id: "spotify-controls",
  name: "SpotifyControls",
  version: "1.0.0",
  description: "Shows what Spotify plays above your name, with buttons to control it.",
  authors: ["Sunrise"],
  permissions: ["MEDIA_CONTROL", "UI_SLOTS"],
  settings,

  start(ctx) {
    player = startPlayer(ctx);
    return () => {
      player?.stop();
      player = null;
    };
  },

  onSettingChange(key, value) {
    if (key === "showWhilePaused") {
      settings.set("showWhilePaused", Boolean(value));
      player?.update();
    }
  },
});
