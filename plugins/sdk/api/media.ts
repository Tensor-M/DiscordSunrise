export interface MediaClient {}

export interface RawMedia {}

export function createMedia(_raw: () => RawMedia): MediaClient {
  return {};
}
