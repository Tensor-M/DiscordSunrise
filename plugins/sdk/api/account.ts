import { parseJsonOrNull } from "../json.ts";
import type { HandlerId, UiEvent } from "../types.ts";

export interface MarkAllReadOptions {
  dms?: boolean;
  mutedServers?: boolean;
}

export interface MarkedRead {
  servers: number;
  dms: number;
}

export interface AccountClient {
  getShowActivity(): boolean | null;
  setShowActivity(on: boolean): void;
  onShowActivityChange(listener: (on: boolean | null) => void): () => void;
  markAllRead(options: MarkAllReadOptions, done?: (marked: MarkedRead | null) => void): void;
}

export interface RawAccount {
  getShowActivity(): boolean | null | undefined;
  setShowActivity(on: boolean): void;
  onShowActivityChange(listener: (on: boolean | null) => void): number;
  offShowActivityChange(id: number): void;
  markAllRead(dms: boolean, mutedServers: boolean, handlerId: HandlerId): void;
}

export function createAccount(
  raw: () => RawAccount,
  listen: (run: (event: UiEvent) => void) => HandlerId,
): AccountClient {
  return {
    getShowActivity: () => raw().getShowActivity() ?? null,
    setShowActivity: (on) => raw().setShowActivity(on),
    onShowActivityChange(listener) {
      const id = raw().onShowActivityChange(listener);
      return () => raw().offShowActivityChange(id);
    },
    markAllRead({ dms = true, mutedServers = true }, done) {
      const handlerId = listen((event) => {
        if (typeof event === "object" && "Input" in event) done?.(parseJsonOrNull<MarkedRead>(event.Input));
      });
      raw().markAllRead(dms, mutedServers, handlerId);
    },
  };
}
