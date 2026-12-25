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
  listenOnce: (run: (event: UiEvent, stop: () => void) => void) => { id: HandlerId; cancel: () => void },
): AccountClient {
  return {
    getShowActivity: () => raw().getShowActivity() ?? null,
    setShowActivity: (on) => raw().setShowActivity(on),
    onShowActivityChange(listener) {
      const id = raw().onShowActivityChange(listener);
      return () => raw().offShowActivityChange(id);
    },
    markAllRead({ dms = true, mutedServers = true }, done) {
      const { id, cancel } = listenOnce((event, stop) => {
        if (typeof event === "object" && "Input" in event) {
          stop();
          done?.(parseJsonOrNull<MarkedRead>(event.Input));
        }
      });
      try {
        raw().markAllRead(dms, mutedServers, id);
      } catch (error) {
        cancel();
        throw error;
      }
    },
  };
}
