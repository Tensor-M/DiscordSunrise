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
}

export interface RawAccount {
  getShowActivity(): boolean | null | undefined;
  setShowActivity(on: boolean): void;
  onShowActivityChange(listener: (on: boolean | null) => void): number;
  offShowActivityChange(id: number): void;
}

export function createAccount(raw: () => RawAccount): AccountClient {
  return {
    getShowActivity: () => raw().getShowActivity() ?? null,
    setShowActivity: (on) => raw().setShowActivity(on),
    onShowActivityChange(listener) {
      const id = raw().onShowActivityChange(listener);
      return () => raw().offShowActivityChange(id);
    },
  };
}
