import {
  OptionType,
  definePlugin,
  definePluginSettings,
  type SunriseClient,
  type VoiceBoosts,
} from "@sunrise/sdk";

const BOOSTS_KEY = "boosts";

export const settings = definePluginSettings({
  max: {
    type: OptionType.SLIDER,
    title: "Highest volume (%)",
    description: "How far the volume sliders of people and streams go. Discord stops at 200.",
    default: 300,
    min: 250,
    max: 400,
    step: 50,
  },
});

let restoreLimit: (() => void) | null = null;
let isRunning = false;

function raiseLimit(ctx: SunriseClient): void {
  try {
    restoreLimit = ctx.voice.raiseLimit({
      max: settings.store.max,
      saved: ctx.storage.get<VoiceBoosts>(BOOSTS_KEY),
      onChange: (boosts) => ctx.storage.set(BOOSTS_KEY, boosts),
    });
  } catch (error) {
    const isTaken = String(error).includes("already owned by plugin");
    ctx.notices.error(
      isTaken
        ? "Another plugin already raises the volume limit. Turn it off, then turn VolumeBooster off and on"
        : "VolumeBooster cannot go above 200% in this version of Discord",
    );
  }
}

export default definePlugin({
  id: "volume-booster",
  name: "VolumeBooster",
  version: "1.0.2",
  description: "Make quiet people and streams louder than Discord's 200%.",
  authors: ["Sunrise"],
  permissions: ["VOICE_VOLUME", "STORAGE_KV"],
  subscribedEvents: [],
  settings,

  start(ctx) {
    isRunning = true;
    raiseLimit(ctx);
    return () => {
      isRunning = false;
      restoreLimit?.();
      restoreLimit = null;
    };
  },

  onSettingChange(_key, value, ctx) {
    settings.set("max", Number(value));
    if (!isRunning) return;
    raiseLimit(ctx);
  },
});
