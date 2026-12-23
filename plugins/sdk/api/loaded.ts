export interface LoadedClient {}

export interface RawLoaded {}

export function createLoaded(_raw: () => RawLoaded): LoadedClient {
  return {};
}
