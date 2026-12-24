import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import gameActivity from "../builtin/game-activity.ts";
import { createMockHost } from "./mock-host.ts";

const BUTTON = "game-activity-toggle";

describe("GameActivityToggle", () => {
  let host: ReturnType<typeof createMockHost>;

  beforeEach(() => {
    host = createMockHost("game-activity", gameActivity.permissions);
    gameActivity.start();
  });

  afterEach(() => {
    gameActivity.stop();
    host.cleanup();
  });

  const drawn = () => {
    const nodes: any[] = host.state.guiRules.get(BUTTON)!.payload;
    return {
      button: nodes.find((node) => node.on_click !== null),
      icon: nodes.find((node) => node.widget_type.Icon)!.widget_type.Icon as string,
    };
  };
  const click = () => host.fireUiEvent(drawn().button.on_click);

  test("sits between deafen and the settings", () => {
    expect(host.state.guiRules.get(BUTTON)).toMatchObject({
      mode: "insertBefore",
      selector: "#account-row",
      name: "settings",
    });
    expect(drawn().button.style).toMatchObject({ width: 32, height: 32, radius: 8, hide_below: 320 });
  });

  test("shows the state and follows it, wherever it was changed", () => {
    const unknown = drawn();
    expect(unknown.button.tooltip).toContain("not available");
    expect(unknown.button.style.opacity).toBeLessThan(1);
    host.account.changeShowActivity(true);
    const shown = drawn();
    expect(shown.button.tooltip).toBe("Stop sharing my activity");
    host.account.changeShowActivity(false);
    const hidden = drawn();
    expect(hidden.button.tooltip).toBe("Share my activity");
    expect(hidden.icon).not.toBe(shown.icon);
    expect(hidden.button.style.fg).not.toEqual(shown.button.style.fg);
    for (const { button, icon } of [shown, hidden]) {
      expect(button.style.opacity).toBe(1);
      expect(host.state.svgAssets.has(icon)).toBe(true);
    }
    expect(host.account.actions).toEqual([]);
  });

  test("a click asks for the other state, once until Discord has answered", () => {
    host.account.changeShowActivity(true);
    click();
    click();
    expect(host.account.actions).toEqual([{ showActivity: false }]);
    expect(drawn().button.tooltip).toBe("Stop sharing my activity");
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
    expect(drawn().button.tooltip).toBe("Stop sharing my activity");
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

  test("leaves nothing behind when it is turned off", () => {
    host.account.changeShowActivity(true);
    click();
    gameActivity.stop();
    expect(host.state.guiRules.size + host.account.listeners.size + host.timers.running).toBe(0);
    host.account.changeShowActivity(false);
    expect(host.state.guiRules.size).toBe(0);
  });
});
