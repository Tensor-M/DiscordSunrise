import { describe, expect, test } from "bun:test";
import quickDelete from "../builtin/quick-delete.ts";
import { createMockHost } from "./mock-host.ts";

describe("QuickDelete", () => {
  test("deletes with the chosen key until it stops", () => {
    const host = createMockHost("quick-delete", quickDelete.permissions);
    quickDelete.start();
    expect(host.state.deleteKey).toBe("backspace");
    quickDelete.onSettingChange!("key", "delete");
    expect(host.state.deleteKey).toBe("delete");
    quickDelete.stop();
    expect(host.state.deleteKey).toBeNull();
    quickDelete.onSettingChange!("key", "backspace");
    expect(host.state.deleteKey).toBeNull();
    host.cleanup();
  });

  test("still starts, and says so, if this Discord cannot do it", () => {
    const host = createMockHost("quick-delete", quickDelete.permissions);
    host.raw.chat.deleteOnClick = () => {
      throw new Error("unavailable");
    };
    quickDelete.start();
    expect(host.state.notices.map((notice) => notice.level)).toEqual(["Error"]);
    quickDelete.stop();
    host.cleanup();
  });
});
