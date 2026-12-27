import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import type { ChannelRecord, LoadedMessage, MessageRecord, UiNode } from "@sunrise/sdk";
import platformIndicators, { DEVICES, settings } from "../builtin/platform-indicators.ts";
import { createMockHost } from "./mock-host.ts";

const MAYA = "200000000000000055";
const CHANNEL = "300000000000000007";
const MESSAGE = "400000000000000009";

describe("PlatformIndicators", () => {
  let host: ReturnType<typeof createMockHost>;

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
    platformIndicators.start();
    expect(host.decorate.prefixes.length).toBe(4);
    platformIndicators.stop();
    expect(host.decorate.prefixes).toEqual([]);
    expect(host.presences.watchers).toBe(0);
    expect(host.loaded.listening).toBe(0);
  });

  test("shows devices beside names and leaves the status dots alone", () => {
    const lists = ["dm-name-box-", "member-row-", "profile-card-"];
    platformIndicators.start();
    const shown = () => host.decorate.prefixes.sort();
    expect(shown()).toEqual(["dm-name-box-", "member-row-", "message-header-", "profile-card-"]);
    settings.store.showInChat = false;
    expect(shown()).toEqual(lists);
    settings.store.showInChat = true;
    expect(shown()).toContain("message-header-");
  });

  test("refreshes multiple slots for the same user and tracks user reassignments", () => {
    const LEO = "200000000000000056";
    const MSG_1 = "400000000000000010";
    const MSG_2 = "400000000000000011";
    const MSG_3 = "400000000000000012";
    message(MSG_1, MAYA);
    message(MSG_2, MAYA);
    message(MSG_3, LEO);
    platformIndicators.start();

    expect(icons(`message-header-${MSG_1}`).shown).toEqual([]);
    expect(icons(`message-header-${MSG_2}`).shown).toEqual([]);
    expect(icons(`message-header-${MSG_3}`).shown).toEqual([]);

    host.presences.set(MAYA, { desktop_status: "online" });
    collect();
    expect(icons(`message-header-${MSG_1}`).shown).toEqual(["desktop icon-status-online"]);
    expect(icons(`message-header-${MSG_2}`).shown).toEqual(["desktop icon-status-online"]);
    expect(icons(`message-header-${MSG_3}`).shown).toEqual([]);

    // Reassign MSG_2 from MAYA to LEO, trigger redraw via MAYA presence update, then verify LEO updates MSG_2
    message(MSG_2, LEO);
    host.presences.set(MAYA, { mobile_status: "idle" });
    collect();
    expect(icons(`message-header-${MSG_1}`).shown).toEqual(["phone icon-status-idle"]);
    expect(icons(`message-header-${MSG_2}`).shown).toEqual([]);

    host.presences.set(LEO, { web_status: "dnd" });
    collect();
    expect(icons(`message-header-${MSG_2}`).shown).toEqual(["browser icon-status-dnd"]);
    expect(icons(`message-header-${MSG_3}`).shown).toEqual(["browser icon-status-dnd"]);
  });

  test("resolves unresolved message slots on onLoaded and indexes them for future presence updates", () => {
    const MSG_1 = "400000000000000020";
    const MSG_2 = "400000000000000021";
    host.presences.set(MAYA, { web_status: "online" });
    platformIndicators.start();

    expect(icons(`message-header-${MSG_1}`).shown).toEqual([]);
    expect(icons(`message-header-${MSG_2}`).shown).toEqual([]);

    message(MSG_1, MAYA);
    host.loaded.load([{ id: MSG_1, channel_id: CHANNEL } as LoadedMessage]);
    expect(icons(`message-header-${MSG_1}`).shown).toEqual(["browser icon-status-online"]);
    expect(icons(`message-header-${MSG_2}`).shown).toEqual([]);

    host.presences.set(MAYA, { desktop_status: "dnd" });
    collect();
    expect(icons(`message-header-${MSG_1}`).shown).toEqual(["desktop icon-status-dnd"]);
    expect(icons(`message-header-${MSG_2}`).shown).toEqual([]);
  });

  test("evicts oldest tracked slots past MAX_DRAWN from reverse and unresolved indexes", () => {
    const prefixesByHandler = new Map<number, string>();
    const refreshes: { prefix: string; ids: string[] }[] = [];
    const origAdd = host.raw.gui.addDecorator;
    const origRefresh = host.raw.gui.refreshDecorations;
    host.raw.gui.addDecorator = (prefix, handlerId, beside, placeJson) => {
      prefixesByHandler.set(handlerId, prefix);
      origAdd(prefix, handlerId, beside, placeJson);
    };
    host.raw.gui.refreshDecorations = (handlerId, idsJson) => {
      refreshes.push({
        prefix: prefixesByHandler.get(handlerId) ?? String(handlerId),
        ids: idsJson ? (JSON.parse(idsJson) as string[]) : [],
      });
      origRefresh(handlerId, idsJson);
    };

    platformIndicators.start();

    // Slot 0: resolved to MAYA (will be evicted)
    // Slot 1: unresolved message (will be evicted)
    // Slot 2: resolved to MAYA (will remain tracked)
    const evictedMayaMsg = "500000000000000000";
    const evictedUnknownMsg = "500000000000000001";
    const keptMayaMsg = "500000000000000002";
    message(evictedMayaMsg, MAYA);
    message(keptMayaMsg, MAYA);

    host.decorate.show(`message-header-${evictedMayaMsg}`);
    host.decorate.show(`message-header-${evictedUnknownMsg}`);
    host.decorate.show(`message-header-${keptMayaMsg}`);

    // Fill 2047 more slots (total 2050 > MAX_DRAWN = 2048), evicting the first 2 slots
    for (let i = 3; i < 2050; i++) {
      const id = String(500000000000000000n + BigInt(i));
      const userId = String(600000000000000000n + BigInt(i));
      message(id, userId);
      host.decorate.show(`message-header-${id}`);
    }

    refreshes.length = 0;
    host.presences.set(MAYA, { desktop_status: "online" });
    collect();
    expect(refreshes).toEqual([{ prefix: "message-header-", ids: [keptMayaMsg] }]);

    // Loading the evicted unresolved message should not trigger a refresh
    refreshes.length = 0;
    message(evictedUnknownMsg, MAYA);
    host.loaded.load([{ id: evictedUnknownMsg, channel_id: CHANNEL } as LoadedMessage]);
    expect(refreshes).toEqual([]);
  });

  test("refreshes only affected slots and skips non-message surfaces on onLoaded", () => {
    const LEO = "200000000000000056";
    const MSG_UNRESOLVED = "400000000000000030";
    const MSG_RESOLVED = "400000000000000031";
    const prefixesByHandler = new Map<number, string>();
    const refreshes: { prefix: string; ids: string[] }[] = [];
    const origAdd = host.raw.gui.addDecorator;
    const origRefresh = host.raw.gui.refreshDecorations;
    host.raw.gui.addDecorator = (prefix, handlerId, beside, placeJson) => {
      prefixesByHandler.set(handlerId, prefix);
      origAdd(prefix, handlerId, beside, placeJson);
    };
    host.raw.gui.refreshDecorations = (handlerId, idsJson) => {
      refreshes.push({
        prefix: prefixesByHandler.get(handlerId) ?? String(handlerId),
        ids: idsJson ? (JSON.parse(idsJson) as string[]) : [],
      });
      origRefresh(handlerId, idsJson);
    };

    message(MSG_RESOLVED, LEO);
    channel(1, [MAYA]);
    platformIndicators.start();

    host.decorate.show(`member-row-${MAYA}`);
    host.decorate.show(`member-row-${LEO}`);
    host.decorate.show(`profile-card-${MAYA}`);
    host.decorate.show(`dm-name-box-${CHANNEL}`);
    // Unresolved DM channel whose ID collides with MSG_UNRESOLVED to verify dm-name-box- is skipped by onLoaded
    host.decorate.show(`dm-name-box-${MSG_UNRESOLVED}`);
    host.decorate.show(`message-header-${MSG_UNRESOLVED}`);
    host.decorate.show(`message-header-${MSG_RESOLVED}`);

    // Presence update for MAYA only refreshes MAYA's tracked slots
    refreshes.length = 0;
    host.presences.set(MAYA, { desktop_status: "online" });
    collect();
    expect(refreshes).toEqual([
      { prefix: "member-row-", ids: [MAYA] },
      { prefix: "dm-name-box-", ids: [CHANNEL] },
      { prefix: "profile-card-", ids: [MAYA] },
    ]);

    // Unrelated presence update triggers zero refreshes
    refreshes.length = 0;
    host.presences.set("999999999999999999", { desktop_status: "online" });
    collect();
    expect(refreshes).toEqual([]);

    // onLoaded only refreshes message-header- and skips dm-name-box-, member-row-, and profile-card-
    refreshes.length = 0;
    message(MSG_UNRESOLVED, MAYA);
    host.loaded.load([
      { id: MSG_UNRESOLVED, channel_id: CHANNEL } as LoadedMessage,
      { id: MSG_RESOLVED, channel_id: CHANNEL } as LoadedMessage,
    ]);
    expect(refreshes).toEqual([{ prefix: "message-header-", ids: [MSG_UNRESOLVED] }]);

    // When showInChat is disabled, onLoaded does not trigger any refreshes
    settings.store.showInChat = false;
    refreshes.length = 0;
    host.loaded.load([{ id: MSG_UNRESOLVED, channel_id: CHANNEL } as LoadedMessage]);
    expect(refreshes).toEqual([]);
  });
});
