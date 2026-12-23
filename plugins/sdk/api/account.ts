export interface AccountClient {}

export interface RawAccount {}

export function createAccount(_raw: () => RawAccount): AccountClient {
  return {};
}
