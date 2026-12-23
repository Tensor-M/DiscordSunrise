import { describe, expect, test } from "bun:test";
import { createSunriseClient } from "@sunrise/sdk";
import { createMockHost } from "./mock-host.ts";

describe("title bar buttons", () => {
  test("a button keeps what an update does not mention", () => {
    const host = createMockHost("bar");
    const { gui } = createSunriseClient();
    const clicks: string[] = [];
    const unmount = gui.mountTitleBarButton({
      id: "a",
      icon: "icons/Inbox.svg",
      tooltip: "First",
      onClick: () => clicks.push("first"),
      onClickOutside: () => clicks.push("outside"),
    });
    const first = host.titleBar.buttons.get("a")!;
    expect(first).toMatchObject({ plugin_id: "bar", svg_asset_path: "icons/Inbox.svg", active: false, danger: false });
    host.fireUiEvent(first.handler_id, "Click");
    host.fireUiEvent(first.outside_handler_id!, "Click");
    expect(clicks).toEqual(["first", "outside"]);

    gui.updateTitleBarButton({ id: "a", danger: true, tooltip: "Second", onClickOutside: null });
    const second = host.titleBar.buttons.get("a")!;
    expect(second).toEqual({ ...first, danger: true, tooltip: "Second", outside_handler_id: null });

    unmount();
    gui.updateTitleBarButton({ id: "a", tooltip: "Third" });
    expect(host.titleBar.buttons.size).toBe(0);
    host.cleanup();
  });

  test("icons that a plugin registered are found by their name", () => {
    const host = createMockHost("bar");
    const { gui } = createSunriseClient();
    gui.mountTitleBarButton({ id: "a", icon: "own", activeIcon: 12, tooltip: "" });
    expect(host.titleBar.buttons.get("a")).toMatchObject({
      svg_asset_path: "sunrise/icons/bar/own.svg",
      active_icon_id: 12,
      active_svg_asset_path: null,
    });
    host.cleanup();
  });

  test("buttons need the permission for the interface", () => {
    const host = createMockHost("bar", []);
    const { gui } = createSunriseClient();
    expect(() => gui.mountTitleBarButton({ id: "a", icon: 1, tooltip: "" })).toThrow("UI_SLOTS");
    host.cleanup();
  });
});
