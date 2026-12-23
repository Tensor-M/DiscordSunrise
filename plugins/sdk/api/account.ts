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
   * Whether others see what the user is playing, "Share my activity" in Discord's settings.
   * `null` while it is not known, and if more than one account is open.
   */
  getShowActivity(): boolean | null;
  /**
   * Turns "Share my activity" on or off.
   * Everything here that changes the account works once for each click, while the click is handled.
   */
  setShowActivity(on: boolean): void;
  /** Runs `listener` when it changes, also in Discord's settings or on another device. */
  onShowActivityChange(listener: (on: boolean | null) => void): () => void;
  /**
   * Marks everything as read, like "Mark As Read" on every server and DM. It cannot be undone.
   * `done` gets how many servers and DMs had something unread, or null if Discord could not do
   * it. Discord saves it afterwards, so do not tell the user that it is saved.
   */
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
        if (typeof event === "object" && "Input" in event) done?.(JSON.parse(event.Input));
      });
      raw().markAllRead(dms, mutedServers, handlerId);
    },
  };
}
