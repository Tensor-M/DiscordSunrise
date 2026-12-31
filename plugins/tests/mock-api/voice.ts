import type { RawVoice, VoiceBoosts } from "@sunrise/sdk";

export interface MockVolumeLimit {
  max: number;
  saved: VoiceBoosts;
}

export function createMockVoice() {
  const volumes = new Map<string, number>();
  const key = (userId: string, isStream: boolean) => `${isStream ? "stream" : "person"}:${userId}`;
  let limit: MockVolumeLimit | null = null;
  let onChange: (() => void) | null = null;
  const raw: RawVoice = {
    getVolume: (userId, isStream) => volumes.get(key(userId, isStream)),
    setVolume(userId, isStream, percent) {
      if (!(percent >= 0 && percent <= (limit?.max ?? 200))) throw new Error("invalid volume");
      volumes.set(key(userId, isStream), percent);
    },
    boosts: () => JSON.stringify(limit?.saved),
    raiseLimit(limitJson, _handlerId, handler) {
      if (mock.isUnsupported) throw new Error("volumes cannot be changed");
      if (mock.owner) throw new Error(`voice volume limit is already owned by plugin '${mock.owner}'`);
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
    isUnsupported: false,
    owner: "",
    get limit() {
      return limit;
    },
    changeBoosts(boosts: VoiceBoosts) {
      if (limit) limit.saved = boosts;
      onChange?.();
    },
  };
  return mock;
}
