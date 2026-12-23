export interface DecorateClient {}

export interface RawDecorate {}

export function createDecorate(_raw: () => RawDecorate): DecorateClient {
  return {};
}
