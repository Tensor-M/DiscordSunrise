import { allocateHandlerId } from "../ui.ts";

/** Everybody who is louder than Discord allows, by user id, in percent. */
export interface VoiceBoosts {
  people: Record<string, number>;
  streams: Record<string, number>;
}

export interface VolumeOptions {
  /** The person's stream instead of the person. */
  stream?: boolean;
}

export interface VolumeLimitOptions {
  /** Where the sliders end, from 200 to 400 percent. */
  max: number;
  /** The boosts that `onChange` got the last time. */
  saved?: VoiceBoosts | null;
  /** Gets all boosts whenever they change, so that you can store them. */
  onChange?(boosts: VoiceBoosts): void;
}

export interface VoiceClient {
  /** In percent, as Discord's volume slider shows it. `null` while Discord is busy or nobody is signed in. */
  getVolume(userId: string, options?: VolumeOptions): number | null;
  /** The same as moving Discord's slider. It ends at 200, or where `raiseLimit` has put it. */
  setVolume(userId: string, percent: number, options?: VolumeOptions): void;
  /**
   * Lets Discord's volume sliders go past 200%. The part above 200% stays on this PC.
   * The returned function puts the limit and everybody above it back to 200%.
   */
  raiseLimit(options: VolumeLimitOptions): () => void;
}

export interface RawVoice {
  getVolume(userId: string, isStream: boolean): number | null | undefined;
  setVolume(userId: string, isStream: boolean, percent: number): void;
  raiseLimit(limitJson: string, handlerId: number, onChange: (eventJson: string) => void): void;
  restoreLimit(): void;
}

export function createVoice(raw: () => RawVoice): VoiceClient {
  let raises = 0;
  return {
    getVolume: (userId, options) => raw().getVolume(userId, options?.stream ?? false) ?? null,
    setVolume: (userId, percent, options) => raw().setVolume(userId, options?.stream ?? false, percent),
    raiseLimit({ max, saved, onChange }) {
      raw().raiseLimit(JSON.stringify({ max, saved: saved ?? {} }), allocateHandlerId(), (eventJson) => {
        const event = JSON.parse(eventJson) as { Input: string };
        onChange?.(JSON.parse(event.Input) as VoiceBoosts);
      });
      const raise = ++raises;
      return () => {
        if (raise === raises) raw().restoreLimit();
      };
    },
  };
}
