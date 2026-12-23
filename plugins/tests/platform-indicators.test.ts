import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import type { ChannelRecord, LoadedMessage, MessageRecord, UiNode } from "@sunrise/sdk";
import platformIndicators, { DEVICES, settings } from "../builtin/platform-indicators.ts";
import { createMockHost } from "./mock-host.ts";

const MAYA = "200000000000000055";
const CHANNEL = "300000000000000007";
const MESSAGE = "400000000000000009";

describe("PlatformIndicators", () => {
  let host: ReturnType<typeof createMockHost>;

  /** Which icon in which color, and the tooltips. */
  const icons = (element: string) => {
    const [nodes = []] = host.decorate.show(element);
    const shown = (nodes as UiNode[]).flatMap((node) => {
      const type = node.widget_type as { Icon?: string };
      const color = node.style.fg as { Token?: string; Rgba?: number[] };
      return type.Icon ? [`${type.Icon.match(/device-([\w-]+)\./)![1]} ${color.Token ?? color.Rgba}`] : [];
    });
    return { shown, tooltips: nodes.flatMap((node) => node.tooltip ?? []) };
  };
  const collect = () => host.timers.advance(100);
  const message = (id: string, author: string) => {
    host.state.messages.set(id, { id, author_id: author, channel_id: CHANNEL } as MessageRecord);
  };
  const channel = (type: number, recipients: string[]) => {
    host.state.channels.set(CHANNEL, { id: CHANNEL, channel_type: type, recipient_ids: recipients } as ChannelRecord);
  };

  beforeEach(() => {
    host = createMockHost("platform-indicators", platformIndicators.permissions);
    settings.reset();
    settings.store.where = "name";
  });
  afterEach(() => {
    platformIndicators.stop();
    host.cleanup();
  });

  test("shows each device in the color of its status", () => {
    host.presences.set(MAYA, {
      desktop_status: "online",
      web_status: "idle",
      mobile_status: "dnd",
      embedded_status: "online",
      vr_status: "idle",
    });
    platformIndicators.start();
    expect(icons(`member-row-${MAYA}`)).toEqual({
      shown: [
        "desktop icon-status-online",
        "browser icon-status-idle",
        "phone icon-status-dnd",
        "console icon-status-online",
        "vr icon-status-idle",
      ],
      tooltips: [
        "Desktop: Online",
        "Browser: Idle",
        "Phone: Do Not Disturb",
        "Console: Online",
        "VR headset: Idle",
      ],
    });
    expect(DEVICES.length).toBe(5);
    expect(host.state.notices).toEqual([]);
  });

  test("is purple while someone streams", () => {
    const activity = { name: "Drawing", details: null, state: null, start_ms: null, end_ms: null };
    host.presences.set(MAYA, { desktop_status: "dnd", activities: [{ ...activity, activity_type: 1 }] });
    platformIndicators.start();
    expect(icons(`member-row-${MAYA}`)).toEqual({
      shown: ["desktop 145,71,255,255"],
      tooltips: ["Desktop: Do Not Disturb (streaming)"],
    });
  });

  test("shows nothing for people who are offline, and for bots", () => {
    platformIndicators.start();
    expect(host.decorate.show(`member-row-${MAYA}`)).toEqual([]);
    host.presences.set("56", { web_status: "online" });
    host.state.users.set("56", { id: "56", username: "helper", bot: true } as any);
    expect(host.decorate.show("member-row-56")).toEqual([]);
  });

  test("changes when devices do, in all places at once", () => {
    message(MESSAGE, MAYA);
    channel(1, [MAYA]);
    platformIndicators.start();
    const places = [`member-row-${MAYA}`, `message-header-${MESSAGE}`, `dm-name-box-${CHANNEL}`, `profile-card-${MAYA}`];
    for (const place of places) expect(icons(place).shown).toEqual([]);

    host.presences.set(MAYA, { mobile_status: "online" });
    collect();
    for (const place of places) expect(icons(place).shown).toEqual(["phone icon-status-online"]);

    host.presences.set(MAYA, { desktop_status: "idle" });
    collect();
    for (const place of places) expect(icons(place).shown).toEqual(["desktop icon-status-idle"]);

    host.presences.set(MAYA, null);
    collect();
    for (const place of places) expect(icons(place).shown).toEqual([]);
  });

  test("puts the icons beside the name", () => {
    platformIndicators.start();
    expect(host.decorate.placesOf("member-row-")).toEqual(["name"]);
    expect(host.decorate.placesOf("message-header-")).toEqual(["name"]);
    expect(host.decorate.placesOf("profile-card-")).toEqual(["name"]);
    // This box has nothing but the name in it.
    expect(host.decorate.placesOf("dm-name-box-")).toEqual(["end"]);
  });

  test("shows the author of older messages once Discord has loaded them", () => {
    host.presences.set(MAYA, { web_status: "online" });
    platformIndicators.start();
    expect(icons(`message-header-${MESSAGE}`).shown).toEqual([]);
    message(MESSAGE, MAYA);
    host.loaded.load([{ id: MESSAGE, channel_id: CHANNEL } as LoadedMessage]);
    expect(icons(`message-header-${MESSAGE}`).shown).toEqual(["browser icon-status-online"]);
  });

  test("leaves groups in the list of direct messages alone", () => {
    host.presences.set(MAYA, { desktop_status: "online" });
    channel(3, [MAYA]);
    platformIndicators.start();
    expect(icons(`dm-name-box-${CHANNEL}`).shown).toEqual([]);
  });

  test("everything goes when it stops", () => {
    settings.store.where = "both";
    platformIndicators.start();
    expect(host.decorate.prefixes.length).toBe(5);
    platformIndicators.stop();
    expect(host.decorate.prefixes).toEqual([]);
    expect(host.presences.watchers).toBe(0);
    expect(host.loaded.listening).toBe(0);
  });

  const DOT = "avatar-status-";
  const CHAT = "message-header-";
  const LISTS = ["dm-name-box-", "member-row-", "profile-card-"];

  test("shows each device in one place, and in chat beside the name", () => {
    settings.reset();
    platformIndicators.start();
    const shown = () => host.decorate.prefixes.sort();
    expect(shown()).toEqual([DOT, CHAT]);
    settings.store.where = "name";
    expect(shown()).toEqual([LISTS[0], LISTS[1], CHAT, LISTS[2]]);
    settings.store.where = "both";
    expect(shown()).toEqual([DOT, LISTS[0], LISTS[1], CHAT, LISTS[2]]);
    settings.store.where = "avatar";
    settings.store.showInChat = false;
    expect(shown()).toEqual([DOT]);
  });

  test("uses the names if the dots in this Discord cannot be replaced", () => {
    settings.reset();
    host.decorate.state.canReplaceStatusDots = false;
    platformIndicators.start();
    expect(host.decorate.prefixes.sort()).toEqual([LISTS[0], LISTS[1], CHAT, LISTS[2]]);
  });

  test("puts the most active device on the avatar and names all of them", () => {
    settings.reset();
    platformIndicators.start();
    const dot = (devices: Record<string, string>) => {
      host.presences.set(MAYA, devices);
      collect();
      return icons(`${DOT}${MAYA}`);
    };
    const [green, yellow, red] = ["69,163,102,255", "255,192,78,255", "218,62,68,255"];
    expect(dot({ desktop_status: "idle" }).shown).toEqual([`desktop-dot ${yellow}`]);
    expect(dot({ mobile_status: "dnd" }).shown).toEqual([`phone-dot ${red}`]);
    expect(dot({ desktop_status: "idle", mobile_status: "online" })).toEqual({
      shown: [`phone-dot ${green}`],
      tooltips: ["Desktop: Idle, Phone: Online"],
    });
    expect(dot({ web_status: "online", mobile_status: "online" }).shown).toEqual([`phone-dot ${green}`]);
    expect(dot({ web_status: "dnd", vr_status: "idle" }).shown).toEqual([`vr-dot ${yellow}`]);
    expect(dot({ embedded_status: "online" }).shown).toEqual([`console-dot ${green}`]);
  });

  test("keeps Discord's dot for bots and for people it knows nothing about", () => {
    settings.reset();
    host.presences.set("56", { web_status: "online" });
    host.state.users.set("56", { id: "56", username: "helper", bot: true } as any);
    platformIndicators.start();
    expect(host.decorate.show(`${DOT}56`)).toEqual([]);
    expect(host.decorate.show(`${DOT}${MAYA}`)).toEqual([]);
  });

  test("finds the person if Discord only names the direct message", () => {
    settings.reset();
    channel(1, [MAYA]);
    host.presences.set(MAYA, { desktop_status: "online" });
    platformIndicators.start();
    expect(icons(`${DOT}${CHANNEL}`).tooltips).toEqual(["Desktop: Online"]);
    host.presences.set(MAYA, null);
    collect();
    expect(host.decorate.show(`${DOT}${CHANNEL}`)).toEqual([]);
  });
});
