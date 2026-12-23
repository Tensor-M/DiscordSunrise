export interface VoiceClient {}

export interface RawVoice {}

export function createVoice(_raw: () => RawVoice): VoiceClient {
  return {};
}
