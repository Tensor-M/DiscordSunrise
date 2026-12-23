import type { HandlerId, UiEvent } from "../types.ts";

export interface MarkAllReadOptions {
  /** DMs and group DMs as well. On if you leave it out. */
  dms?: boolean;
  /** Servers that the user muted as well. On if you leave it out. */
  mutedServers?: boolean;
}

export interface MarkedRead {
  servers: number;
  dms: number;
}

export interface AccountClient {
  /**
   * Turns "Share my activity" on or off, the same as in Discord's settings.
   * Everything here that changes the account works once for each click, while the click is handled.
   */
  setShowActivity(on: boolean): void;
  /**
   * Marks everything as read, like "Mark As Read" on every server and DM. It cannot be undone.
   * `done` gets how many servers and DMs had something unread, or null if Discord could not do
   * it. Discord saves it afterwards, so do not tell the user that it is saved.
   */
  markAllRead(options: MarkAllReadOptions, done?: (marked: MarkedRead | null) => void): void;
}

export interface RawAccount {
  setShowActivity(on: boolean): void;
  markAllRead(dms: boolean, mutedServers: boolean, handlerId: HandlerId): void;
}

export function createAccount(
  raw: () => RawAccount,
  listen: (run: (event: UiEvent) => void) => HandlerId,
): AccountClient {
  return {
    setShowActivity: (on) => raw().setShowActivity(on),
    markAllRead({ dms = true, mutedServers = true }, done) {
      const handlerId = listen((event) => {
        if (typeof event === "object" && "Input" in event) done?.(JSON.parse(event.Input));
      });
      raw().markAllRead(dms, mutedServers, handlerId);
    },
  };
}
