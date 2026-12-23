import type { RawVoice, VoiceBoosts } from "@sunrise/sdk";

export interface MockVolumeLimit {
  max: number;
  saved: VoiceBoosts;
}

export function createMockVoice() {
  const volumes = new Map<string, number>();
  const key = (userId: string, isStream: boolean) => `${isStream ? "stream" : "person"}:${userId}`;
  let limit: MockVolumeLimit | null = null;
  let onChange: ((eventJson: string) => void) | null = null;
  const raw: RawVoice = {
    getVolume: (userId, isStream) => volumes.get(key(userId, isStream)),
    setVolume(userId, isStream, percent) {
      if (!(percent >= 0 && percent <= (limit?.max ?? 200))) throw new Error("invalid volume");
      volumes.set(key(userId, isStream), percent);
    },
    raiseLimit(limitJson, _handlerId, handler) {
      if (mock.isUnsupported) throw new Error("volumes cannot be changed");
      const { max, saved } = JSON.parse(limitJson);
      limit = { max, saved: { people: {}, streams: {}, ...saved } };
      onChange = handler;
    },
    restoreLimit() {
      limit = null;
      onChange = null;
    },
  };
  const mock = {
    raw,
    volumes,
    /** As if this version of Discord did not have what is needed. */
    isUnsupported: false,
    get limit() {
      return limit;
    },
    /** As if the user had moved a slider past 200%, or back. */
    changeBoosts(boosts: VoiceBoosts) {
      onChange?.(JSON.stringify({ Input: JSON.stringify(boosts) }));
    },
  };
  return mock;
}
