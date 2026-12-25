import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import type { MediaState, UiEvent, UiNode } from "@sunrise/sdk";
import spotifyControls, { settings } from "../builtin/spotify-controls.ts";
import { createMockHost } from "./mock-host.ts";

const SONG: MediaState = {
  title: "Test Song",
  artist: "Test Artist",
  album: "Test Album",
  cover: "sunrise/pictures/test.png",
  playing: true,
  position_ms: 72_000,
  at_ms: 1_000,
  duration_ms: 185_000,
  rate: 1,
  can: { play: true, next: true, previous: true, seek: true },
  shuffle: false,
  repeat: "off",
  volume: 0.8,
};

describe("SpotifyControls", () => {
  let host: ReturnType<typeof createMockHost>;

  const nodes = (): UiNode[] => [...host.state.guiRules.values()].flatMap((rule) => rule.payload);
  const node = (key: string): UiNode => {
    const found = nodes().find((n) => n.key === key);
    if (!found) throw new Error(`there is no ${key}`);
    return found;
  };
  const texts = () =>
    nodes().flatMap(({ widget_type: w }) => (typeof w === "object" && "Text" in w ? [w.Text] : []));
  const use = (key: string, event: UiEvent = "Click") => {
    const { on_click, on_change } = node(key);
    host.state.uiHandlers.get((event === "Click" ? on_click : on_change)!)!(JSON.stringify(event));
    return host.media.commands.at(-1);
  };

  beforeEach(() => {
    host = createMockHost("spotify-controls", spotifyControls.permissions);
    settings.set("showWhilePaused", true);
    spotifyControls.start();
  });
  afterEach(() => {
    spotifyControls.stop();
    host.cleanup();
  });

  test("is there only while Spotify is", () => {
    expect(nodes()).toEqual([]);
    host.media.report(SONG);
    expect([...host.state.guiRules.values()]).toMatchObject([{ mode: "prepend", selector: "#user-panels" }]);
    expect(texts()).toEqual(["Test Song", "Test Artist"]);
    host.media.report({ ...SONG, title: "Another Song" });
    expect(host.state.guiRules.size).toBe(1);
    expect(texts()).toContain("Another Song");
    expect(host.media.heard.length).toBe(2);
    host.media.report(null);
    expect(host.state.guiRules.size).toBe(0);

    host.media.report(SONG);
    spotifyControls.stop();
    expect(host.state.guiRules.size).toBe(0);
    expect(host.media.watching).toBe(0);
  });

  test("shows a song that already plays when it is turned on", () => {
    spotifyControls.stop();
    host.media.report(SONG);
    spotifyControls.start();
    expect(texts()).toContain("Test Song");
  });

  test("the buttons and bars do what they say", () => {
    host.media.report(SONG);
    const app = "spotify";
    expect(node("play").tooltip).toBe("Pause");
    expect(use("play")).toEqual({ app, command: "pause" });
    expect(use("previous")).toEqual({ app, command: "previous" });
    expect(use("next")).toEqual({ app, command: "next" });
    expect(use("cover")).toEqual({ app, command: "open" });
    expect(use("title")).toEqual({ app, command: "open" });
    expect(use("time", { Slider: 90_000 })).toEqual({ app, command: "seek", value: 90_000 });
    expect(use("shuffle")).toEqual({ app, command: "shuffle", value: 1 });
    expect(use("repeat")).toEqual({ app, command: "repeat", value: 2 });
    expect(use("volume", { Slider: 35 })).toEqual({ app, command: "volume", value: 0.35 });

    host.media.report({ ...SONG, playing: false, shuffle: true, repeat: "all" });
    expect(node("play").tooltip).toBe("Play");
    expect(use("play")).toEqual({ app, command: "play" });
    expect(use("shuffle")).toEqual({ app, command: "shuffle", value: 0 });
    expect(use("repeat")).toEqual({ app, command: "repeat", value: 1 });
    host.media.report({ ...SONG, repeat: "one" });
    expect(use("repeat")).toEqual({ app, command: "repeat", value: 0 });
  });

  test("unmuting brings the old volume back", () => {
    host.media.report(SONG);
    expect(use("mute")).toMatchObject({ command: "volume", value: 0 });
    host.media.report({ ...SONG, volume: 0 });
    expect(node("mute").tooltip).toBe("Unmute");
    expect(use("mute")).toMatchObject({ command: "volume", value: 0.8 });
  });

  test("shows nothing that the player cannot do", () => {
    const can = { play: true, next: false, previous: false, seek: false };
    host.media.report({ ...SONG, artist: "", cover: null, can, shuffle: null, repeat: null, volume: null });
    expect(node("next")).toMatchObject({ on_click: null, disabled: true });
    expect(node("time").on_change).toBeNull();
    for (const key of ["shuffle", "repeat", "mute", "volume"]) {
      expect(nodes().some((n) => n.key === key)).toBe(false);
    }
    expect(nodes().every((n) => n.style.show_on_hover === undefined)).toBe(true);
    host.media.report({ ...SONG, duration_ms: 0 });
    expect(nodes().some((n) => n.key === "time")).toBe(false);
  });

  test("can hide while the music is paused", () => {
    host.media.report({ ...SONG, playing: false });
    expect(texts()).toContain("Test Song");
    spotifyControls.onSettingChange?.("showWhilePaused", false);
    expect(nodes()).toEqual([]);
    host.media.report(SONG);
    expect(texts()).toContain("Test Song");
  });

  test("falls back safely on unknown repeat modes and prototype keys", () => {
    for (const repeat of ["unknown", "toString"] as unknown as MediaState["repeat"][]) {
      host.media.report({ ...SONG, repeat });
      expect(node("repeat").tooltip).toBe("Repeat");
      expect(use("repeat")).toEqual({ app: "spotify", command: "repeat", value: 2 });
    }
  });

  test("disables playback and seek controls when song.can is missing", () => {
    host.media.report({ ...SONG, can: undefined as unknown as MediaState["can"] });
    expect(node("previous")).toMatchObject({ on_click: null, disabled: true });
    expect(node("play")).toMatchObject({ on_click: null, disabled: true });
    expect(node("next")).toMatchObject({ on_click: null, disabled: true });
    expect(node("time").on_change).toBeNull();
  });
});
