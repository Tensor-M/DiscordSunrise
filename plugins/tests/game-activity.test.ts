import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import gameActivity, { settings } from "../builtin/game-activity.ts";
import { createMockHost } from "./mock-host.ts";

const BUTTON = "game-activity-toggle";

describe("GameActivityToggle", () => {
  let host: ReturnType<typeof createMockHost>;

  beforeEach(() => {
    host = createMockHost("game-activity", gameActivity.permissions);
    settings.set("position", "message-box");
    gameActivity.start();
  });

  afterEach(() => {
    gameActivity.stop();
    host.cleanup();
  });

  const button = () => host.state.chatbarButtons.get(BUTTON);
  const click = () => host.fireUiEvent(button().handler_id);

  test("shows the state and follows it, wherever it was changed", () => {
    expect(button().tooltip).toContain("not available");
    host.account.changeShowActivity(true);
    expect(button()).toMatchObject({ active: false, tooltip: "Stop sharing my activity" });
    host.account.changeShowActivity(false);
    expect(button()).toMatchObject({ active: true, tooltip: "Share my activity" });
    expect(host.state.svgAssets.has(button().svg_asset_path)).toBe(true);
    expect(host.state.svgAssets.has(button().active_svg_asset_path)).toBe(true);
    expect(host.account.actions).toEqual([]);
  });

  test("a click asks for the other state, once until Discord has answered", () => {
    host.account.changeShowActivity(true);
    click();
    click();
    expect(host.account.actions).toEqual([{ showActivity: false }]);
    expect(button().active).toBe(false);
    host.account.changeShowActivity(false);
    click();
    expect(host.account.actions).toEqual([{ showActivity: false }, { showActivity: true }]);
    host.account.changeShowActivity(true);
    host.timers.advance(60_000);
    expect(host.state.notices).toEqual([]);
  });

  test("says so if Discord did not change it, and can be clicked again", () => {
    host.account.changeShowActivity(true);
    click();
    host.timers.advance(60_000);
    expect(host.state.notices.length).toBe(1);
    expect(button().active).toBe(false);
    click();
    expect(host.account.actions.length).toBe(2);
  });

  test("changes nothing while the state is not known", () => {
    click();
    host.account.changeShowActivity(true);
    host.account.changeShowActivity(null);
    click();
    expect(host.account.actions).toEqual([]);
    expect(host.state.notices.length).toBe(2);
  });

  test("moves next to mute and deafen and back", () => {
    host.account.changeShowActivity(false);
    gameActivity.onSettingChange?.("position", "user-panel");
    expect(host.state.chatbarButtons.size).toBe(0);
    const drawn = () => host.state.guiRules.get(BUTTON)!.payload.find((node: any) => node.on_click !== null);
    expect(host.state.guiRules.get(BUTTON)).toMatchObject({ mode: "prepend", selector: "#buttons" });
    expect(drawn().tooltip).toBe("Share my activity");
    host.fireUiEvent(drawn().on_click);
    expect(host.account.actions).toEqual([{ showActivity: true }]);

    host.account.changeShowActivity(true);
    expect(drawn().tooltip).toBe("Stop sharing my activity");
    gameActivity.onSettingChange?.("position", "message-box");
    expect(host.state.guiRules.size).toBe(0);
    expect(button().tooltip).toBe("Stop sharing my activity");
  });

  test("leaves nothing behind when it is turned off", () => {
    host.account.changeShowActivity(true);
    click();
    gameActivity.stop();
    expect(host.state.chatbarButtons.size + host.state.guiRules.size).toBe(0);
    expect(host.account.listeners.size + host.timers.running).toBe(0);
    host.account.changeShowActivity(false);
    expect(host.state.chatbarButtons.size).toBe(0);
  });
});
