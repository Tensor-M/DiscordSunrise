import { parseJsonOrNull } from "../json.ts";
import { createLifecycle } from "../lifecycle.ts";
import { allocateHandlerId } from "../ui.ts";

export interface VoiceBoosts {
  people: Record<string, number>;
  streams: Record<string, number>;
}

export interface VolumeOptions {
  stream?: boolean;
}

export interface VolumeLimitOptions {
  max: number;
  saved?: VoiceBoosts | null;
  onChange?(boosts: VoiceBoosts): void;
}

export interface VoiceClient {
  getVolume(userId: string, options?: VolumeOptions): number | null;
  setVolume(userId: string, percent: number, options?: VolumeOptions): void;
  raiseLimit(options: VolumeLimitOptions): () => void;
}

export interface RawVoice {
  getVolume(userId: string, isStream: boolean): number | null | undefined;
  setVolume(userId: string, isStream: boolean, percent: number): void;
  boosts(): string;
  raiseLimit(limitJson: string, handlerId: number, onChange: () => void): void;
  restoreLimit(): void;
}

export function createVoice(raw: () => RawVoice): VoiceClient {
  let raises = 0;
  return {
    getVolume: (userId, options) => raw().getVolume(userId, options?.stream ?? false) ?? null,
    setVolume: (userId, percent, options) => raw().setVolume(userId, options?.stream ?? false, percent),
    raiseLimit({ max, saved, onChange }) {
      const raise = raises + 1;
      const life = createLifecycle(() => {
        if (raise === raises) raw().restoreLimit();
      });
      raw().raiseLimit(
        JSON.stringify({ max, saved: saved ?? {} }),
        allocateHandlerId(),
        life.guard(() => {
          if (raise !== raises) return;
          const boosts = parseJsonOrNull<VoiceBoosts>(raw().boosts());
          if (boosts) onChange?.(boosts);
        }),
      );
      raises = raise;
      return life.dispose;
    },
  };
}
