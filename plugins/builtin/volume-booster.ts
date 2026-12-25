import {
  OptionType,
  definePlugin,
  definePluginSettings,
  type SunriseClient,
  type VoiceBoosts,
} from "@sunrise/sdk";

const BOOSTS_KEY = "boosts";
const DEFAULT_VOLUME = 300;
const MIN_VOLUME = 250;
const MAX_VOLUME = 400;

export const settings = definePluginSettings({
  max: {
    type: OptionType.SLIDER,
    title: "Highest volume (%)",
    description: "How far the volume sliders of people and streams go. Discord stops at 200.",
    default: DEFAULT_VOLUME,
    min: MIN_VOLUME,
    max: MAX_VOLUME,
    step: 50,
  },
});

let restoreLimit: (() => void) | null = null;
let isRunning = false;
let currentMax = DEFAULT_VOLUME;

function validMax(value: unknown): number | null {
  const max = Number(value);
  return Number.isFinite(max) && max >= MIN_VOLUME && max <= MAX_VOLUME ? max : null;
}

function raiseLimit(ctx: SunriseClient): void {
  try {
    restoreLimit = ctx.voice.raiseLimit({
      max: currentMax,
      saved: ctx.storage.get<VoiceBoosts>(BOOSTS_KEY),
      onChange: (boosts) => ctx.storage.set(BOOSTS_KEY, boosts),
    });
  } catch {
    ctx.notices.error("VolumeBooster cannot go above 200% in this version of Discord");
  }
}

export default definePlugin({
  id: "volume-booster",
  name: "VolumeBooster",
  version: "1.0.1",
  description: "Make quiet people and streams louder than Discord's 200%.",
  authors: ["Sunrise"],
  permissions: ["VOICE_VOLUME", "STORAGE_KV"],
  subscribedEvents: [],
  settings,

  start(ctx) {
    isRunning = true;
    currentMax = validMax(settings.store.max) ?? DEFAULT_VOLUME;
    if (settings.store.max !== currentMax) settings.set("max", currentMax);
    raiseLimit(ctx);
    return () => {
      isRunning = false;
      restoreLimit?.();
      restoreLimit = null;
    };
  },

  onSettingChange(key, value, ctx) {
    if (key !== "max") return;
    const max = validMax(value);
    if (max === null) {
      settings.set("max", currentMax);
      return;
    }
    currentMax = max;
    settings.set("max", max);
    if (!isRunning) return;
    raiseLimit(ctx);
  },
});
