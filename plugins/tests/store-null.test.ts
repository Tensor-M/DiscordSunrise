import { describe, expect, test } from "bun:test";
import { OptionType, createSunriseClient, definePluginSettings, setSunriseHost, ui } from "@sunrise/sdk";
import { createMockHost } from "./mock-host.ts";

describe("what the core does not know", () => {
  test("is null, although the core answers with undefined", () => {
    const { raw, cleanup } = createMockHost("curious");
    const nothing = () => undefined as never;
    const store = Object.fromEntries(Object.keys(raw.store).map((name) => [name, nothing]));
    setSunriseHost({
      ...raw,
      store: store as unknown as typeof raw.store,
      secrets: { ...raw.secrets, get: nothing },
      storage: { ...raw.storage, get: nothing },
    });
    const ctx = createSunriseClient("curious");
    const { store: read } = ctx;
    for (const value of [
      read.currentUserId(),
      read.currentCall(),
      read.getUser("1"),
      read.getGuild("1"),
      read.getChannel("1"),
      read.getMember("1", "1"),
      read.getMessage("1"),
      read.getVoiceState("1"),
      read.getPresence("1"),
      read.getReadState("1"),
      read.stats(),
      ctx.secrets.get("a"),
      ctx.storage.get("a"),
    ]) {
      expect(value).toBeNull();
    }
    expect(read.isMessageDeleted("1")).toBe(false);
    expect([read.getRelationships(), read.getMessageEdits("1"), read.getTyping("1"), read.listPresences()]).toEqual([
      [],
      [],
      [],
      [],
    ]);
    cleanup();
  });

  test("handles nullish, empty, and malformed JSON across API wrappers, ctx.fetch, and ctx.rest.send", async () => {
    const host = createMockHost("resilient");
    const badInputs: (string | null | undefined)[] = [undefined, null, "", "{bad"];

    for (const bad of badInputs) {
      let loadedListener: ((messagesJson: string) => void) | undefined;
      let sendListener: ((messageJson: string) => unknown) | undefined;
      let voiceChange: (() => void) | undefined;
      let markHandlerId: number | undefined;
      let decorateHandlerId: number | undefined;
      let setDecorationsCalls = 0;

      setSunriseHost({
        ...host.raw,
        fetch: async () => bad as never,
        rest: {
          ...host.raw.rest,
          send: async () => bad as never,
        },
        store: {
          ...host.raw.store,
          listPresences: () => bad as never,
        },
        messages: {
          ...host.raw.messages,
          loaded: () => bad as never,
          get: () => bad as never,
          onLoaded: (fn) => {
            loadedListener = fn;
            return 1;
          },
          offLoaded: () => {},
          onSend: (fn) => {
            sendListener = fn;
            return 1;
          },
          offSend: () => {},
        },
        voice: {
          ...host.raw.voice,
          boosts: () => bad as never,
          raiseLimit: (_limitJson, _handlerId, onChange) => {
            voiceChange = onChange;
          },
          restoreLimit: () => {},
        },
        account: {
          ...host.raw.account,
          markAllRead: (_dms, _muted, handlerId) => {
            markHandlerId = handlerId;
          },
        },
        media: {
          ...host.raw.media,
          current: () => bad as never,
        },
        gui: {
          ...host.raw.gui!,
          addDecorator: (_prefix, handlerId) => {
            decorateHandlerId = handlerId;
          },
          setDecorations: () => {
            setDecorationsCalls += 1;
          },
        },
      });

      const ctx = createSunriseClient("resilient");

      expect(ctx.messages.loaded()).toEqual([]);
      expect(ctx.messages.get("1")).toBeNull();
      expect(ctx.store.listPresences()).toEqual([]);
      expect(ctx.media.current("spotify")).toBeNull();
      expect(await ctx.fetch("https://example.invalid")).toEqual({ status: 0, headers: {}, body: "" });
      expect(await ctx.rest.send("GET", "/channels/1")).toEqual({ status: 0, headers: {}, body: "" });

      let loadedCalls = 0;
      ctx.messages.onLoaded(() => {
        loadedCalls += 1;
      });
      loadedListener?.(bad as never);
      expect(loadedCalls).toBe(0);

      let voiceCalls = 0;
      ctx.voice.raiseLimit({
        max: 400,
        onChange: () => {
          voiceCalls += 1;
        },
      });
      voiceChange?.();
      expect(voiceCalls).toBe(0);

      let markedResult: unknown = "unset";
      ctx.account.markAllRead({}, (marked) => {
        markedResult = marked;
      });
      host.fireUiEvent(markHandlerId!, { Input: bad as never });
      expect(markedResult).toBe(bad === undefined ? "unset" : null);

      let sendCalls = 0;
      ctx.messages.onSend(() => {
        sendCalls += 1;
        return null;
      });
      expect(sendListener?.(bad as never)).toBeNull();
      expect(sendCalls).toBe(0);

      let drawCalls = 0;
      ctx.gui.decorate("avatar-", () => {
        drawCalls += 1;
        return ui.badge("x");
      });
      host.fireUiEvent(decorateHandlerId!, { Submit: bad as never });
      expect(drawCalls).toBe(0);
      expect(setDecorationsCalls).toBe(0);
    }

    host.cleanup();
  });

  test("guards missing host.gui in createDecorate", () => {
    const { raw, cleanup } = createMockHost("headless");
    setSunriseHost({ ...raw, gui: undefined });
    const ctx = createSunriseClient("headless");

    expect(ctx.gui.canReplaceStatusDots()).toBe(false);
    const dec = ctx.gui.decorate("avatar-", () => ui.badge("x"));
    expect(() => dec.refresh()).not.toThrow();
    expect(() => dec.refresh("1")).not.toThrow();
    expect(() => dec.stop()).not.toThrow();

    const dots = ctx.gui.replaceStatusDots(() => ui.badge("y"));
    expect(() => dots.refresh()).not.toThrow();
    expect(() => dots.stop()).not.toThrow();

    cleanup();
  });

  test("settings.load ignores nullish and non-object values without clobbering defaults", () => {
    const settings = definePluginSettings({
      enabled: { type: OptionType.BOOLEAN, default: true },
      label: { type: OptionType.STRING, default: "keep" },
    });

    expect(() => settings.load(null)).not.toThrow();
    expect(() => settings.load(undefined)).not.toThrow();
    expect(() => settings.load("bad" as unknown as Record<string, unknown>)).not.toThrow();
    expect(settings.store.enabled).toBe(true);
    expect(settings.store.label).toBe("keep");
  });

  test("settings.load ignores inherited Object.prototype keys", () => {
    const settings = definePluginSettings({
      enabled: { type: OptionType.BOOLEAN, default: true },
    });

    settings.load({
      enabled: false,
      toString: "polluted",
      valueOf: "polluted",
      constructor: "polluted",
    });

    expect(settings.store.enabled).toBe(false);
    expect(Object.hasOwn(settings.plain, "toString")).toBe(false);
    expect(Object.hasOwn(settings.plain, "valueOf")).toBe(false);
    expect(Object.hasOwn(settings.plain, "constructor")).toBe(false);
  });
});
