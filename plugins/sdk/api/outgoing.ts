export interface OutgoingClient {}

export interface RawOutgoing {}

export function createOutgoing(_raw: () => RawOutgoing): OutgoingClient {
  return {};
}
