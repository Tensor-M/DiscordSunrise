import { expect } from "bun:test";
import type { SunrisePlugin } from "@sunrise/sdk";
import type { createMockHost } from "./mock-host.ts";

export type MockHost = ReturnType<typeof createMockHost>;

export function countMetaEntries(host: MockHost): number {
  let count = 0;
  for (const targets of host.state.meta.values()) {
    for (const entries of targets.values()) {
      count += entries.size;
    }
  }
  return count;
}

export interface KnownResourceLeaks {
  uiHandlers?: number;
  restReqHandlers?: number;
  restRespHandlers?: number;
  accountListeners?: number;
  contextMenuItems?: number;
  templates?: number;
  keptMessages?: number;
}

export function assertPluginClean(host: MockHost, knownLeaks: KnownResourceLeaks = {}): void {
  expect(host.timers.running).toBe(0);
  expect(host.state.mountedSlots.size).toBe(0);
  expect(host.state.mountedTargets.size).toBe(0);
  expect(host.state.guiRules.size).toBe(0);
  expect(host.state.chatbarButtons.size).toBe(0);
  expect(host.titleBar.buttons.size).toBe(0);
  expect(host.state.endpointRules.size).toBe(0);
  expect(host.state.styles.size).toBe(0);
  expect(countMetaEntries(host)).toBe(0);
  expect(host.state.rpcActivity).toBeNull();
  expect(host.voice.limit).toBeNull();
  expect(host.state.modals.size).toBe(0);
  expect(host.state.commands.size).toBe(0);
  expect(host.state.keybinds.length).toBe(0);
  expect(host.state.gatewayHandlers.length).toBe(0);
  expect(host.decorate.prefixes.length).toBe(0);
  expect(host.decorate.isMenuTranslateShown).toBe(false);
  expect(host.outgoing.listening).toBe(0);
  expect(host.loaded.listening).toBe(0);
  expect(host.state.uiHandlers.size).toBe(knownLeaks.uiHandlers ?? 0);
  expect(host.state.restReqHandlers.length).toBe(knownLeaks.restReqHandlers ?? 0);
  expect(host.state.restRespHandlers.length).toBe(knownLeaks.restRespHandlers ?? 0);
  expect(host.account.listeners.size).toBe(knownLeaks.accountListeners ?? 0);
  expect(host.state.contextMenuItems.length).toBe(knownLeaks.contextMenuItems ?? 0);
  expect(host.state.templates.length).toBe(knownLeaks.templates ?? 0);
  expect(host.loaded.kept.size).toBe(knownLeaks.keptMessages ?? 0);
}

export interface LifecycleVerificationOptions {
  plugin: SunrisePlugin<any>;
  host: MockHost;
  advanceTimersMs?: number;
  settingChanges?: [string, unknown][];
  afterStop?: () => void | Promise<void>;
  knownLeaks?: KnownResourceLeaks;
}

export async function verifyPluginLifecycle({
  plugin,
  host,
  advanceTimersMs = 0,
  settingChanges = [],
  afterStop,
  knownLeaks,
}: LifecycleVerificationOptions): Promise<void> {
  plugin.stop();
  assertPluginClean(host, knownLeaks);

  const baseline = {
    notices: host.state.notices.length,
    rpcClearCount: host.state.rpcClearCount,
    replays: host.state.replays.length,
    sentRest: host.state.sentRest.length,
    fetchCalls: host.state.fetchCalls.length,
    replyMoves: host.state.replyMoves.length,
  };

  if (advanceTimersMs > 0) {
    host.timers.advance(advanceTimersMs);
  }

  if (afterStop) {
    await afterStop();
  }

  for (const [key, value] of settingChanges) {
    plugin.onSettingChange?.(key, value);
  }

  // Calling stop() again must remain idempotent with zero side effects.
  plugin.stop();

  assertPluginClean(host, knownLeaks);
  expect(host.state.notices.length).toBe(baseline.notices);
  expect(host.state.rpcClearCount).toBe(baseline.rpcClearCount);
  expect(host.state.replays.length).toBe(baseline.replays);
  expect(host.state.sentRest.length).toBe(baseline.sentRest);
  expect(host.state.fetchCalls.length).toBe(baseline.fetchCalls);
  expect(host.state.replyMoves.length).toBe(baseline.replyMoves);
}
