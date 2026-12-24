import { parseJsonOrNull } from "../json.ts";

export type MediaApp = "spotify";
export type RepeatMode = "off" | "one" | "all";

export interface MediaState {
  title: string;
  artist: string;
  album: string;
  cover: string | null;
  playing: boolean;
  position_ms: number;
  at_ms: number;
  duration_ms: number;
  rate: number;
  can: { play: boolean; next: boolean; previous: boolean; seek: boolean };
  shuffle: boolean | null;
  repeat: RepeatMode | null;
  volume: number | null;
}

export interface MediaClient {
  current(app: MediaApp): MediaState | null;
  onChange(app: MediaApp, run: (state: MediaState | null) => void): () => void;
  play(app: MediaApp): void;
  pause(app: MediaApp): void;
  next(app: MediaApp): void;
  previous(app: MediaApp): void;
  seek(app: MediaApp, ms: number): void;
  setShuffle(app: MediaApp, on: boolean): void;
  setRepeat(app: MediaApp, mode: RepeatMode): void;
  setVolume(app: MediaApp, volume: number): void;
  open(app: MediaApp): void;
}

export interface RawMedia {
  current(app: string): string | null | undefined;
  watch(app: string, run: () => void): number;
  heard(id: number): void;
  unwatch(id: number): void;
  control(app: string, command: string, value?: number): void;
}

const REPEAT_MODES: RepeatMode[] = ["off", "one", "all"];

export function createMedia(raw: () => RawMedia): MediaClient {
  const current = (app: MediaApp): MediaState | null => parseJsonOrNull<MediaState>(raw().current(app));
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
