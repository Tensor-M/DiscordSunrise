import { afterEach, describe, expect, test } from "bun:test";
import readAll, { describe as describeMarked, settings } from "../builtin/read-all-notifications.ts";
import { createMockHost } from "./mock-host.ts";

type Host = ReturnType<typeof createMockHost>;

const button = (host: Host) => host.titleBar.buttons.get("read-all")!;
const click = (host: Host) => host.fireUiEvent(button(host).handler_id, "Click");

/** Both clicks, with the pause that tells them from a double click. */
function confirm(host: Host) {
  click(host);
  host.timers.advance(400);
  click(host);
}

function start(): Host {
  const host = createMockHost("read-all-notifications", readAll.permissions);
  readAll.start();
  return host;
}

function requests(host: Host) {
  return host.account.actions.flatMap((action) => ("markAllRead" in action ? [action.markAllRead] : []));
}

describe("read-all-notifications", () => {
  afterEach(() => {
    settings.set("includeDMs", true);
    settings.set("includeMutedServers", true);
  });

  test("one click only asks, the second one marks everything", () => {
    const host = start();
    const { tooltip } = button(host);
    expect(button(host)).toMatchObject({ svg_asset_path: "icons/DoubleCheckmark.svg", danger: false });

    click(host);
    expect(requests(host)).toEqual([]);
    expect(button(host)).toMatchObject({ danger: true, tooltip: "Click again to mark everything as read" });

    host.timers.advance(399);
    click(host);
    expect(requests(host)).toEqual([]);
    host.timers.advance(1);
    click(host);
    expect(requests(host)).toMatchObject([{ dms: true, mutedServers: true }]);
    expect(button(host)).toMatchObject({ danger: false, tooltip, outside_handler_id: null });
    expect(host.timers.running).toBe(0);

    click(host);
    expect(requests(host)).toHaveLength(1);
    readAll.stop();
    host.cleanup();
  });

  test("it stops waiting after 3 seconds, or when something else is clicked", () => {
    const host = start();
    click(host);
    host.timers.advance(2999);
    expect(button(host).danger).toBe(true);
    host.timers.advance(1);
    expect(button(host).danger).toBe(false);

    click(host);
    host.fireUiEvent(button(host).outside_handler_id!, "Dismiss");
    expect(button(host).danger).toBe(false);
    expect(host.timers.running).toBe(0);
    click(host);
    expect(requests(host)).toEqual([]);
    readAll.stop();
    host.cleanup();
  });

  test("the settings decide what is included", () => {
    const host = start();
    settings.set("includeDMs", false);
    settings.set("includeMutedServers", false);
    confirm(host);
    expect(requests(host)).toMatchObject([{ dms: false, mutedServers: false }]);
    readAll.stop();
    host.cleanup();
  });

  test("it says what Discord is doing, and never that it is done", () => {
    const host = start();
    const answer = (json: string) => {
      confirm(host);
      host.fireUiEvent(requests(host).at(-1)!.handlerId, { Input: json });
      return host.state.notices.at(-1)!;
    };
    expect(answer('{"servers":12,"dms":1}')).toMatchObject({
      level: "Info",
      message: "Marking 12 servers and 1 DM as read",
    });
    expect(answer('{"servers":0,"dms":0}').message).toBe("You have nothing unread");
    expect(answer("null").level).toBe("Error");
    expect(describeMarked({ servers: 1, dms: 0 })).toBe("Marking 1 server as read");
    expect(describeMarked({ servers: 0, dms: 3 })).toBe("Marking 3 DMs as read");
    readAll.stop();
    host.cleanup();
  });

  test("a Discord that cannot do it is not a crash", () => {
    const host = start();
    host.raw.account.markAllRead = () => {
      throw new Error("this version of Discord cannot mark everything as read");
    };
    confirm(host);
    expect(host.state.notices.at(-1)?.level).toBe("Error");
    expect(button(host).danger).toBe(false);
    readAll.stop();
    host.cleanup();
  });

  test("nothing is left when the plugin is turned off", () => {
    const host = start();
    click(host);
    readAll.stop();
    expect(host.titleBar.buttons.size).toBe(0);
    expect(host.timers.running).toBe(0);
    expect(host.state.commands.size).toBe(0);
    host.cleanup();
  });
});
