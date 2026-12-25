import { describe, expect, test } from "bun:test";
import { definePlugin } from "@sunrise/sdk";
import { builtinPlugins } from "../builtin/index.ts";
import { createMockHost } from "./mock-host.ts";

function snapshotResources(host: ReturnType<typeof createMockHost>) {
  return {
    mountedSlots: host.state.mountedSlots.size,
    mountedTargets: host.state.mountedTargets.size,
    styles: host.state.styles.size,
    commands: host.state.commands.size,
    keybinds: host.state.keybinds.length,
    gatewayHandlers: host.state.gatewayHandlers.length,
    endpointRules: host.state.endpointRules.size,
    chatbarButtons: host.state.chatbarButtons.size,
    guiRules: host.state.guiRules.size,
    modals: host.state.modals.size,
    decorators: host.decorate.prefixes.length,
    timers: host.timers.running,
    titleBarButtons: host.titleBar.buttons.size,
    presenceWatchers: host.presences.watchers,
    loadedListeners: host.loaded.listening,
    outgoingListeners: host.outgoing.listening,
    mediaWatchers: host.media.watching,
    voiceLimit: host.voice.limit === null ? 0 : 1,
    uiHandlers: host.state.uiHandlers.size,
    restReqHandlers: host.state.restReqHandlers.length,
    restRespHandlers: host.state.restRespHandlers.length,
    accountListeners: host.account.listeners.size,
    contextMenuItems: host.state.contextMenuItems.length,
    templates: host.state.templates.length,
    keptMessages: host.loaded.kept.size,
  };
}

type ResourceSnapshot = ReturnType<typeof snapshotResources>;

/**
 * Explicit, tracked baseline exceptions for built-in plugins whose stop() leaves
 * entries in `uiHandlers` or `restReqHandlers` without editing runtime code:
 * - `drawn-handlers.ts` retains up to KEPT_AFTER_USE=2000 unused UI handlers
 *   across teardown (chatbar/titlebar buttons, GUI rules, keybinds, decorators).
 * - `rest.onRequest` disables callbacks via an `active` flag because the raw
 *   host ABI has no `offRequest` method (`no-track`, `silent-typing`).
 * - `spotify-controls` registers 9 `uiHandlers` via `ctx.slots.onEvent` without
 *   calling `offEvent` on `stop()`.
 *
 * Values are exact per-cycle counts; every other resource pool (and every
 * unlisted plugin) is strictly asserted to 0.
 */
const KNOWN_PER_CYCLE_LEAKS: Partial<Record<string, Partial<ResourceSnapshot>>> = {
  "silent-typing": { uiHandlers: 1, restReqHandlers: 1 },
  "no-track": { restReqHandlers: 1 },
  "message-logger": { uiHandlers: 1 },
  translate: { uiHandlers: 2 },
  "platform-indicators": { uiHandlers: 5 },
  "read-all-notifications": { uiHandlers: 1 },
  "spotify-controls": { uiHandlers: 9 },
  "quick-reply": { uiHandlers: 2 },
  "game-activity": { uiHandlers: 1 },
};

function scaleLeaks(leaks: Partial<ResourceSnapshot>, cycles: number): Partial<ResourceSnapshot> {
  const scaled: Partial<ResourceSnapshot> = {};
  for (const [key, value] of Object.entries(leaks) as [keyof ResourceSnapshot, number][]) {
    scaled[key] = value * cycles;
  }
  return scaled;
}

function addLeaks(base: ResourceSnapshot, delta: Partial<ResourceSnapshot>): ResourceSnapshot {
  const result = { ...base };
  for (const [key, value] of Object.entries(delta) as [keyof ResourceSnapshot, number][]) {
    result[key] += value;
  }
  return result;
}

function assertCleanTeardown(
  host: ReturnType<typeof createMockHost>,
  allowedLeaks: Partial<ResourceSnapshot> = {},
) {
  expect(snapshotResources(host)).toEqual({
    mountedSlots: 0,
    mountedTargets: 0,
    styles: 0,
    commands: 0,
    keybinds: 0,
    gatewayHandlers: 0,
    endpointRules: 0,
    chatbarButtons: 0,
    guiRules: 0,
    modals: 0,
    decorators: 0,
    timers: 0,
    titleBarButtons: 0,
    presenceWatchers: 0,
    loadedListeners: 0,
    outgoingListeners: 0,
    mediaWatchers: 0,
    voiceLimit: 0,
    uiHandlers: 0,
    restReqHandlers: 0,
    restRespHandlers: 0,
    accountListeners: 0,
    contextMenuItems: 0,
    templates: 0,
    keptMessages: 0,
    ...allowedLeaks,
  });
}

describe("Built-in plugin conformance", () => {
  test("every built-in plugin has its own ID", () => {
    expect(new Set(builtinPlugins.map(({ id }) => id)).size).toBe(builtinPlugins.length);
  });

  test("rejects a plugin that calls a host API missing from its declared permissions", () => {
    const plugin = definePlugin({
      id: "undeclared-perm-test",
      name: "UndeclaredPermTest",
      description: "Attempts to use storage without STORAGE_KV permission",
      permissions: ["UI_SLOTS"],
      start(ctx) {
        ctx.storage.set("forbidden", true);
      },
    });
    const host = createMockHost(plugin.id, plugin.permissions);
    try {
      expect(() => plugin.start()).toThrow("storage.set needs STORAGE_KV in permissions");
    } finally {
      plugin.stop();
      host.cleanup();
    }
  });

  for (const plugin of builtinPlugins) {
    describe(`plugin:${plugin.id}`, () => {
      test("starts cleanly, tears down all host resources on stop(), and remounts cleanly", () => {
        const host = createMockHost(plugin.id, plugin.permissions);
        const knownLeaks = KNOWN_PER_CYCLE_LEAKS[plugin.id] ?? {};
        plugin.settings?.reset();
        try {
          plugin.start();
          const firstStart = snapshotResources(host);

          plugin.stop();
          assertCleanTeardown(host, scaleLeaks(knownLeaks, 1));

          // Remount cycle: stop() -> start() -> stop()
          plugin.start();
          const secondStart = snapshotResources(host);
          expect(secondStart).toEqual(addLeaks(firstStart, knownLeaks));

          plugin.stop();
          assertCleanTeardown(host, scaleLeaks(knownLeaks, 2));
        } finally {
          plugin.stop();
          plugin.settings?.reset();
          host.cleanup();
        }
      });
    });
  }
});
