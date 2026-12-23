/** A plugin can only ask for the players in this list, and never sees what other apps play. */
export type MediaApp = "spotify";
export type RepeatMode = "off" | "one" | "all";

/** Times are in milliseconds. */
export interface MediaState {
  title: string;
  artist: string;
  album: string;
  /** For `ui.image`. */
  cover: string | null;
  playing: boolean;
  /** Where the song was at `at_ms`, a time like `Date.now()`. */
  position_ms: number;
  at_ms: number;
  /** 0 if the player does not say. */
  duration_ms: number;
  rate: number;
  /** `play` is for both `play` and `pause`. */
  can: { play: boolean; next: boolean; previous: boolean; seek: boolean };
  /** Null if the player cannot shuffle. The same goes for `repeat`. */
  shuffle: boolean | null;
  repeat: RepeatMode | null;
  /** The player's own volume on this PC, 0 to 1. Null while it has none. */
  volume: number | null;
}

export interface MediaClient {
  /** Null if the player is closed or plays nothing, and until `onChange` has told the first news. */
  current(app: MediaApp): MediaState | null;
  /** Runs when the song or the player changes, but not just because time passes. */
  onChange(app: MediaApp, run: (state: MediaState | null) => void): () => void;
  play(app: MediaApp): void;
  pause(app: MediaApp): void;
  next(app: MediaApp): void;
  previous(app: MediaApp): void;
  seek(app: MediaApp, ms: number): void;
  setShuffle(app: MediaApp, on: boolean): void;
  setRepeat(app: MediaApp, mode: RepeatMode): void;
  /** 0 to 1. Only for this player, the same as in the Windows volume mixer. */
  setVolume(app: MediaApp, volume: number): void;
  /** Brings the player to the front, or starts it. */
  open(app: MediaApp): void;
}

export interface RawMedia {
  current(app: string): string | null | undefined;
  /** `run` has to end with `heard`, or it runs again. */
  watch(app: string, run: () => void): number;
  heard(id: number): void;
  unwatch(id: number): void;
  control(app: string, command: string, value?: number): void;
}

const REPEAT_MODES: RepeatMode[] = ["off", "one", "all"];

export function createMedia(raw: () => RawMedia): MediaClient {
  const current = (app: MediaApp): MediaState | null => {
    const json = raw().current(app);
    return json ? JSON.parse(json) : null;
  };
  const control = (command: string) => (app: MediaApp) => raw().control(app, command);
  return {
    current,
    onChange(app, run) {
      const id = raw().watch(app, () => {
        run(current(app));
        raw().heard(id);
      });
      return () => raw().unwatch(id);
    },
    play: control("play"),
    pause: control("pause"),
    next: control("next"),
    previous: control("previous"),
    seek: (app, ms) => raw().control(app, "seek", ms),
    setShuffle: (app, on) => raw().control(app, "shuffle", on ? 1 : 0),
    setRepeat: (app, mode) => raw().control(app, "repeat", REPEAT_MODES.indexOf(mode)),
    setVolume: (app, volume) => raw().control(app, "volume", volume),
    open: control("open"),
  };
}
