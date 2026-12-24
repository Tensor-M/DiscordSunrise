import { describe, expect, test } from "bun:test";
import quickReply, { settings as quickReplySettings } from "../builtin/quick-reply.ts";
import { createMockHost } from "./mock-host.ts";

describe("QuickReply", () => {
  test("moves the reply up and down with Ctrl+Up and Ctrl+Down", () => {
    const host = createMockHost("quick-reply", quickReply.permissions);
    quickReply.start();
    const press = (shortcut: string) =>
      host.fireUiEvent(host.state.keybinds.find((keybind) => keybind.shortcut === shortcut)!.handler_id);
    press("ctrl-up");
    quickReplySettings.set("ping", false);
    press("ctrl-down");
    expect(host.state.replyMoves).toEqual([
      { to: "older", ping: true },
      { to: "newer", ping: false },
    ]);
    quickReply.stop();
    expect(host.state.keybinds.length).toBe(0);
    host.cleanup();
  });
});
