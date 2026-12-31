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
    restRespHandlers: host.state.restRespHandlers.length,
    accountListeners: host.account.listeners.size,
    contextMenuItems: host.contextMenu.state.items.length,
    expressionMenuItem: host.expressions.state.menuItem === null ? 0 : 1,
    deleteKey: host.state.deleteKey === null ? 0 : 1,
    menuTranslateShown: host.decorate.isMenuTranslateShown ? 1 : 0,
    templates: host.state.templates.length,
    keptMessages: host.loaded.kept.size,
  };
}

function assertCleanTeardown(host: ReturnType<typeof createMockHost>) {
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
    restRespHandlers: 0,
    accountListeners: 0,
    contextMenuItems: 0,
    expressionMenuItem: 0,
    deleteKey: 0,
    menuTranslateShown: 0,
    templates: 0,
    keptMessages: 0,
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
        plugin.settings?.reset();
        try {
          plugin.start();
          const firstStart = snapshotResources(host);

          plugin.stop();
          assertCleanTeardown(host);

          // Remount cycle: stop() -> start() -> stop()
          plugin.start();
          const secondStart = snapshotResources(host);
          expect(secondStart).toEqual(firstStart);

          plugin.stop();
          assertCleanTeardown(host);
        } finally {
          plugin.stop();
          plugin.settings?.reset();
          host.cleanup();
        }
      });
    });
  }
});
