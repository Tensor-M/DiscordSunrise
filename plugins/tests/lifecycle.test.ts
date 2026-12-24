import { describe, expect, test } from "bun:test";
import {
  allocateHandlerId,
  createLifecycle,
  createSunriseClient,
  definePlugin,
  ui,
  type MediaState,
  type RestRequest,
  type RestResponse,
} from "@sunrise/sdk";
import { createMockHost } from "./mock-host.ts";

const SONG: MediaState = {
  title: "Track",
  artist: "Artist",
  album: "Album",
  cover: null,
  playing: true,
  position_ms: 0,
  at_ms: 1_000,
  duration_ms: 100_000,
  rate: 1,
  can: { play: true, next: true, previous: true, seek: true },
  shuffle: false,
  repeat: "off",
  volume: 1,
};

describe("createLifecycle", () => {
  test("guards sync/async callbacks and runs teardown once", async () => {
    let tornDown = 0;
    const life = createLifecycle(() => {
      tornDown += 1;
    });
    expect(life.active).toBe(true);

    const syncFn = life.guard((n: number) => n * 2, -1);
    expect(syncFn(5)).toBe(10);

    let resolvePending!: (value: string) => void;
    const asyncFn = life.guardAsync(
      () =>
        new Promise<string>((resolve) => {
          resolvePending = resolve;
        }),
      null as string | null,
    );
    const inFlight = asyncFn();

    let rejectPending!: (error: Error) => void;
    const asyncErrFn = life.guardAsync(
      () =>
        new Promise<string>((_, reject) => {
          rejectPending = reject;
        }),
      null as string | null,
    );
    const inFlightErr = asyncErrFn();

    life.dispose();
    life.dispose();
    expect(life.active).toBe(false);
    expect(tornDown).toBe(1);
    expect(syncFn(5)).toBe(-1);

    resolvePending("mutated");
    rejectPending(new Error("late failure"));
    expect(await inFlight).toBeNull();
    expect(await inFlightErr).toBeNull();
  });

  test("propagates async rejection while still active", async () => {
    const life = createLifecycle();
    const asyncFn = life.guardAsync(async () => {
      throw new Error("boom");
    }, null as string | null);
    await expect(asyncFn()).rejects.toThrow("boom");
  });
});

describe("store.onPresences lifecycle", () => {
  test("cancels pending 100ms timer on unsubscribe and ignores later events", () => {
    const host = createMockHost("presences-life");
    const client = createSunriseClient();
    let unwatchCalls = 0;
    const origUnwatch = host.raw.store.unwatchPresences.bind(host.raw.store);
    host.raw.store.unwatchPresences = (id) => {
      unwatchCalls += 1;
      origUnwatch(id);
    };

    const seen: string[][] = [];
    const off = client.store.onPresences((ids) => seen.push(ids));
    const [handlerId] = [...host.state.uiHandlers.keys()];
    expect(handlerId).toBeDefined();

    // Trigger presence update -> schedules 100ms collection timer
    host.presences.set("42", { status: "online" });
    expect(host.timers.running).toBe(1);

    // Unsubscribe before the 100ms timer fires
    off();
    off();
    expect(unwatchCalls).toBe(1);
    expect(host.timers.running).toBe(0);
    expect(host.state.uiHandlers.size).toBe(0);

    // Advancing timers must not invoke run
    host.timers.advance(200);
    expect(seen).toEqual([]);

    // Even if a stale event fires on a host without offEvent, no timer is scheduled and run is not invoked
    const hostNoOff = createMockHost("presences-no-off");
    delete hostNoOff.raw.slots.offEvent;
    const clientNoOff = createSunriseClient();
    const seenNoOff: string[][] = [];
    const offNoOff = clientNoOff.store.onPresences((ids) => seenNoOff.push(ids));
    const [staleId] = [...hostNoOff.state.uiHandlers.keys()];
    offNoOff();
    hostNoOff.fireUiEvent(staleId!, "Click");
    expect(hostNoOff.timers.running).toBe(0);
    hostNoOff.timers.advance(200);
    expect(seenNoOff).toEqual([]);

    hostNoOff.cleanup();
  });
});

describe("messages.onSend lifecycle", () => {
  test("in-flight promise resolving after unsubscribe yields null and leaves message untouched", async () => {
    const host = createMockHost("outgoing-life");
    const client = createSunriseClient();
    let offCalls = 0;
    const origOff = host.raw.messages.offSend.bind(host.raw.messages);
    host.raw.messages.offSend = (id) => {
      offCalls += 1;
      origOff(id);
    };

    let resolveMutate!: (val: { content: string; channelId: string; guildId: string | null; editedId: string | null }) => void;
    const offMutate = client.messages.onSend(
      () =>
        new Promise((resolve) => {
          resolveMutate = resolve;
        }),
    );

    const mutateSend = host.outgoing.send("hello");
    offMutate();
    offMutate();
    expect(offCalls).toBe(1);
    resolveMutate({ content: "MUTATED", channelId: "200", guildId: null, editedId: null });
    expect(await mutateSend).toBe("hello");

    let resolveCancel!: (val: null) => void;
    const offCancel = client.messages.onSend(
      () =>
        new Promise<null>((resolve) => {
          resolveCancel = resolve;
        }),
    );

    const cancelSend = host.outgoing.send("keep me");
    offCancel();
    resolveCancel(null);
    expect(await cancelSend).toBe("keep me");

    let rejectLate!: (err: Error) => void;
    const offReject = client.messages.onSend(
      () =>
        new Promise((_, reject) => {
          rejectLate = reject;
        }),
    );
    const rejectSend = host.outgoing.send("still send");
    offReject();
    rejectLate(new Error("late failure"));
    expect(await rejectSend).toBe("still send");

    expect(host.outgoing.listening).toBe(0);
    host.cleanup();
  });
});

describe("gui.decorate lifecycle", () => {
  test("Submit events and refresh() do nothing after stop(), and stop() is idempotent", () => {
    const host = createMockHost("decorate-life");
    delete host.raw.slots.offEvent; // Keep stale handler in table to prove active guard blocks Submit
    const client = createSunriseClient();

    let drawCalls = 0;
    let setDecorationsCalls = 0;
    let refreshCalls = 0;
    let removeCalls = 0;

    const origSet = host.raw.gui!.setDecorations.bind(host.raw.gui!);
    const origRefresh = host.raw.gui!.refreshDecorations.bind(host.raw.gui!);
    const origRemove = host.raw.gui!.removeDecorator.bind(host.raw.gui!);
    host.raw.gui!.setDecorations = (id, json) => {
      setDecorationsCalls += 1;
      origSet(id, json);
    };
    host.raw.gui!.refreshDecorations = (id, idsJson) => {
      refreshCalls += 1;
      origRefresh(id, idsJson);
    };
    host.raw.gui!.removeDecorator = (id) => {
      removeCalls += 1;
      origRemove(id);
    };

    const decorator = client.gui.decorate("user-", (id) => {
      drawCalls += 1;
      return ui.button(`u:${id}`, { onClick: () => {} });
    });
    const [submitHandlerId] = [...host.state.uiHandlers.keys()];

    // Active path works
    host.fireUiEvent(submitHandlerId!, { Submit: JSON.stringify(["10"]) });
    expect(drawCalls).toBe(1);
    expect(setDecorationsCalls).toBe(1);

    decorator.refresh("10");
    expect(refreshCalls).toBe(1);

    // Stop twice -> removeDecorator called once
    decorator.stop();
    decorator.stop();
    expect(removeCalls).toBe(1);

    // Post-stop refresh() and Submit event perform zero host calls
    const drawsBefore = drawCalls;
    const setsBefore = setDecorationsCalls;
    const refreshesBefore = refreshCalls;
    decorator.refresh("10");
    host.fireUiEvent(submitHandlerId!, { Submit: JSON.stringify(["10"]) });
    expect(drawCalls).toBe(drawsBefore);
    expect(setDecorationsCalls).toBe(setsBefore);
    expect(refreshCalls).toBe(refreshesBefore);

    host.cleanup();

    // With offEvent present, stop() clears both Submit handler and drawn tree handlers
    const hostWithOff = createMockHost("decorate-cleanup");
    const clientWithOff = createSunriseClient();
    const dec = clientWithOff.gui.decorate("user-", () => ui.button("click", { onClick: () => {} }));
    hostWithOff.decorate.show("user-1");
    expect(hostWithOff.state.uiHandlers.size).toBe(2);
    dec.stop();
    expect(hostWithOff.state.uiHandlers.size).toBe(0);
    hostWithOff.cleanup();
  });
});

describe("media.onChange lifecycle", () => {
  test("calls heard(id) on throw while active, skips heard(id) on synchronous unwatch()", () => {
    const host = createMockHost("media-life");
    const client = createSunriseClient();

    // 1. Throwing listener still calls heard(id) while active
    const offThrow = client.media.onChange("spotify", () => {
      throw new Error("listener failed");
    });
    expect(() => host.media.report(SONG)).toThrow("listener failed");
    expect(host.media.heard.length).toBe(1);
    offThrow();

    // 2. Synchronous unwatch() inside run skips heard(id)
    let unwatchCalls = 0;
    const origUnwatch = host.raw.media.unwatch.bind(host.raw.media);
    host.raw.media.unwatch = (id) => {
      unwatchCalls += 1;
      origUnwatch(id);
    };

    const heardBefore = host.media.heard.length;
    let offSelf!: () => void;
    let calls = 0;
    offSelf = client.media.onChange("spotify", () => {
      calls += 1;
      offSelf();
      offSelf();
    });
    host.media.report(SONG);
    expect(calls).toBe(1);
    expect(unwatchCalls).toBe(1);
    expect(host.media.heard.length).toBe(heardBefore);
    expect(host.media.watching).toBe(0);

    host.cleanup();
  });
});

describe("voice.raiseLimit lifecycle", () => {
  test("disposer is idempotent and suppresses subsequent onChange callbacks", () => {
    const host = createMockHost("voice-life");
    const client = createSunriseClient();

    let capturedOnChange: (() => void) | null = null;
    const origRaise = host.raw.voice.raiseLimit.bind(host.raw.voice);
    host.raw.voice.raiseLimit = (json, handlerId, cb) => {
      capturedOnChange = cb;
      origRaise(json, handlerId, cb);
    };

    const updates: unknown[] = [];
    const restore = client.voice.raiseLimit({
      max: 300,
      onChange: (boosts) => updates.push(boosts),
    });

    host.voice.changeBoosts({ people: { "1": 250 }, streams: {} });
    expect(updates.length).toBe(1);

    // Disposing twice calls restoreLimit() once
    restore();
    restore();
    expect(host.voice.restoreCount).toBe(1);

    // Even if host invokes stale onChange callback after restore, it is suppressed
    capturedOnChange!();
    expect(updates.length).toBe(1);

    host.cleanup();
  });
});

describe("rest host cleanup and fallback multiplexing", () => {
  test("repeated start/stop cycles leave zero stale entries when offRequest/offResponse exist", () => {
    const host = createMockHost("rest-clean");
    const client = createSunriseClient();

    for (let i = 0; i < 10; i++) {
      const offReq = client.rest.onRequest((req) => ({ ...req, path: `${req.path}?i=${i}` }));
      const offResp = client.rest.onResponse((_req, resp) => ({ ...resp, body: `resp-${i}` }));
      expect(host.state.restReqHandlers.length).toBe(1);
      expect(host.state.restRespHandlers.length).toBe(1);

      const reqOut = host.emitRestRequest({ method: "GET", path: "/test", headers: {}, body: null });
      expect(reqOut).toMatchObject({ path: `/test?i=${i}` });
      const respOut = host.emitRestResponse(
        { method: "GET", path: "/test", headers: {}, body: null },
        { status: 200, headers: {}, body: "{}" },
      );
      expect(respOut.body).toBe(`resp-${i}`);

      offReq();
      offReq();
      offResp();
      offResp();
      expect(host.state.restReqHandlers.length).toBe(0);
      expect(host.state.restRespHandlers.length).toBe(0);
    }

    host.cleanup();
  });

  test("multiplexes through a single host dispatcher when offRequest/offResponse are absent", () => {
    const host = createMockHost("rest-fallback");
    delete host.raw.rest.offRequest;
    delete host.raw.rest.offResponse;
    const client = createSunriseClient();

    const baseReq: RestRequest = { method: "POST", path: "/messages", headers: {}, body: null };
    const baseResp: RestResponse = { status: 200, headers: {}, body: "orig" };

    for (let i = 0; i < 10; i++) {
      const offReq = client.rest.onRequest((req) => ({ ...req, path: `/v${i}` }));
      const offResp = client.rest.onResponse((_req, resp) => ({ ...resp, body: `b${i}` }));

      // Host tables never grow past 1 entry
      expect(host.state.restReqHandlers.length).toBe(1);
      expect(host.state.restRespHandlers.length).toBe(1);

      expect(host.emitRestRequest(baseReq)).toMatchObject({ path: `/v${i}` });
      expect(host.emitRestResponse(baseReq, baseResp).body).toBe(`b${i}`);

      offReq();
      offResp();
    }

    // After all unsubscribed, host table stays flat at 1 and requests/responses pass through untouched
    expect(host.state.restReqHandlers.length).toBe(1);
    expect(host.state.restRespHandlers.length).toBe(1);
    expect(host.emitRestRequest(baseReq)).toEqual(baseReq);
    expect(host.emitRestResponse(baseReq, baseResp)).toEqual(baseResp);

    host.cleanup();
  });
});

describe("slots and UI handler cleanup", () => {
  test("repeated start/stop cycles leave zero stale uiHandlers across slots, bindTreeHandlers, and bindClick", () => {
    const host = createMockHost("slots-clean");
    const plugin = definePlugin({
      name: "SlotsCleanPlugin",
      id: "slots-clean",
      description: "Exercises all slot/UI event registrations",
      start(ctx) {
        const offMount = ctx.slots.mount(
          "message.time",
          "100",
          ui.button("Mount", { onClick: () => {} }),
        );
        const offTemplate = ctx.slots.mountTemplate("username.badges", {
          badgeText: { Const: { Str: "B" } },
          onClick: () => {},
        });
        const directId = allocateHandlerId();
        const offDirect = ctx.slots.onEvent(directId, () => {});
        const offPrepend = ctx.gui.prepend("#a", ui.button("P", { onClick: () => {} }));
        const offAppend = ctx.gui.append("#b", ui.button("A", { onClick: () => {} }));
        const offReplace = ctx.gui.replaceChildren("#c", ui.button("R", { onClick: () => {} }));
        const offChatbar = ctx.gui.mountChatbarButton({
          id: "cb-1",
          icon: 1,
          tooltip: "CB",
          onClick: () => {},
        });
        const offTitlebar = ctx.gui.mountTitleBarButton({
          id: "tb-1",
          icon: 1,
          tooltip: "TB",
          onClick: () => {},
          onClickOutside: () => {},
        });
        const offModal = ctx.gui.openModal({
          id: "m-1",
          title: "Modal",
          body: ui.button("Body", { onClick: () => {} }),
          footer: ui.button("Footer", { onClick: () => {} }),
          onClose: () => {},
        });
        const offKeybind = ctx.keybinds.register(
          { action_id: "k-1", label: "K", shortcut: "ctrl-k" },
          () => {},
        );
        ctx.gui.addContextMenuItem({ id: "cm-1", label: "CM", onClick: () => {} });
        ctx.gui.registerSettingsSection({
          id: "ss-1",
          title: "SS",
          tree: ui.button("S", { onClick: () => {} }),
        });

        expect(host.state.uiHandlers.size).toBeGreaterThan(0);

        return () => {
          offMount();
          offTemplate();
          offDirect();
          offPrepend();
          offAppend();
          offReplace();
          offChatbar();
          offTitlebar();
          offModal();
          offKeybind();
          ctx.gui.clearAll();
        };
      },
    });

    for (let cycle = 0; cycle < 5; cycle++) {
      plugin.start();
      expect(host.state.uiHandlers.size).toBe(15);
      plugin.stop();
      expect(host.state.uiHandlers.size).toBe(0);
    }

    host.cleanup();
  });

  test("silences disposed slot handlers even when host lacks slots.offEvent", () => {
    const host = createMockHost("slots-no-off");
    delete host.raw.slots.offEvent;
    const client = createSunriseClient();

    let clicks = 0;
    const id = allocateHandlerId();
    const off = client.slots.onEvent(id, () => {
      clicks += 1;
    });
    host.fireUiEvent(id, "Click");
    expect(clicks).toBe(1);

    off();
    host.fireUiEvent(id, "Click");
    expect(clicks).toBe(1);

    host.cleanup();
  });

  test("slots.unmount clears handlers registered by slots.mount and slots.mountTemplate", () => {
    const host = createMockHost("slots-unmount");
    const client = createSunriseClient();

    client.slots.mount("message.time", "1", ui.button("A", { onClick: () => {} }));
    client.slots.mountTemplate("message.time", {
      badgeText: { Const: { Str: "T" } },
      onClick: () => {},
    });
    expect(host.state.uiHandlers.size).toBe(2);

    client.slots.unmount("message.time");
    expect(host.state.uiHandlers.size).toBe(0);

    host.cleanup();
  });
});
