export interface AccountClient {
  /**
   * Turns "Share my activity" on or off, the same as in Discord's settings.
   * Everything here that changes the account works once for each click, while the click is handled.
   */
  setShowActivity(on: boolean): void;
}

export interface RawAccount {
  setShowActivity(on: boolean): void;
}

export function createAccount(raw: () => RawAccount): AccountClient {
  return {
    setShowActivity: (on) => raw().setShowActivity(on),
  };
}
