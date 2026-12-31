import { afterEach, describe, expect, test } from "bun:test";
import { createSunriseClient } from "@sunrise/sdk";
import volumeBooster, { settings } from "../builtin/volume-booster.ts";
import { createMockHost } from "./mock-host.ts";

const createHost = () => createMockHost("volume-booster", volumeBooster.permissions);
const BOOSTS = { people: { "100000000000000002": 250 }, streams: { "100000000000000003": 300 } };

describe("VolumeBooster", () => {
  afterEach(() => settings.reset());

  test("raises the limit and puts it back when it is turned off", () => {
    const host = createHost();
    volumeBooster.start();
    expect(host.voice.limit).toEqual({ max: 300, saved: { people: {}, streams: {} } });
    volumeBooster.stop();
    expect(host.voice.limit).toBeNull();
    host.cleanup();
  });

  test("remembers who is louder", () => {
    const host = createHost();
    volumeBooster.start();
    host.voice.changeBoosts(BOOSTS);
    volumeBooster.stop();
    volumeBooster.start();
    expect(host.voice.limit?.saved).toEqual(BOOSTS);
    volumeBooster.stop();
    host.cleanup();
  });

  test("a new highest volume applies at once and keeps the boosts", () => {
    const host = createHost();
    volumeBooster.start();
    host.voice.changeBoosts(BOOSTS);
    volumeBooster.onSettingChange?.("max", 400);
    expect(host.voice.limit).toEqual({ max: 400, saved: BOOSTS });
    volumeBooster.stop();
    expect(host.voice.limit).toBeNull();
    host.cleanup();
  });

  test("says so if this version of Discord cannot do it", () => {
    const host = createHost();
    host.voice.isUnsupported = true;
    volumeBooster.start();
    expect(host.state.notices.map((notice) => notice.level)).toEqual(["Error"]);
    volumeBooster.stop();
    host.cleanup();
  });

  test("says so if another plugin has raised the limit", () => {
    const host = createHost();
    host.voice.owner = "other";
    volumeBooster.start();
    expect(host.state.notices.map((notice) => notice.message)).toEqual([
      expect.stringContaining("Another plugin"),
    ]);
    volumeBooster.stop();
    host.cleanup();
  });
});

describe("ctx.voice", () => {
  test("changes people and streams separately", () => {
    const host = createMockHost();
    const { voice } = createSunriseClient();
    voice.setVolume("5", 80);
    voice.setVolume("5", 150, { stream: true });
    expect([voice.getVolume("5"), voice.getVolume("5", { stream: true })]).toEqual([80, 150]);
    expect(voice.getVolume("6")).toBeNull();
    expect(() => voice.setVolume("5", 201)).toThrow();
    host.cleanup();
  });

  test("an old limit does not take back a newer one", () => {
    const host = createMockHost();
    const { voice } = createSunriseClient();
    const restoreFirst = voice.raiseLimit({ max: 250 });
    const restoreSecond = voice.raiseLimit({ max: 350 });
    restoreFirst();
    expect(host.voice.limit?.max).toBe(350);
    restoreSecond();
    expect(host.voice.limit).toBeNull();
    host.cleanup();
  });
});
