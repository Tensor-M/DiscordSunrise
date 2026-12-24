import { OptionType, definePlugin, definePluginSettings, type RpcActivityInput, type SunriseClient } from "@sunrise/sdk";

export const settings = definePluginSettings({
  enabled: {
    type: OptionType.BOOLEAN,
    title: "Enable custom RPC",
    description: "Publish your configured custom activity to the local Discord IPC socket.",
    default: true,
  },
  appName: {
    type: OptionType.STRING,
    title: "Application name",
    description: "Primary activity title shown on your profile.",
    default: "DiscordSunrise",
  },
  details: {
    type: OptionType.STRING,
    title: "Details line",
    description: "First status detail line below the app name.",
    default: "Customizing Phoenix",
  },
  state: {
    type: OptionType.STRING,
    title: "State line",
    description: "Second status detail line.",
    default: "Idle",
  },
  activityType: {
    type: OptionType.SELECT,
    title: "Activity type",
    description: "Discord Rich Presence activity type.",
    default: "0",
    options: [
      { label: "Playing", value: "0", default: true },
      { label: "Streaming", value: "1" },
      { label: "Listening", value: "2" },
      { label: "Watching", value: "3" },
      { label: "Competing", value: "5" },
    ],
  },
  largeImageKey: {
    type: OptionType.STRING,
    title: "Large image key",
    description: "Asset key or URL for the large icon.",
    default: "",
  },
  largeImageText: {
    type: OptionType.STRING,
    title: "Large image tooltip",
    description: "Hover text for the large icon.",
    default: "",
  },
  buttonLabel: {
    type: OptionType.STRING,
    title: "Button label",
    description: "Optional clickable button label.",
    default: "",
  },
  buttonUrl: {
    type: OptionType.STRING,
    title: "Button URL",
    description: "HTTPS URL opened by the button.",
    default: "",
  },
});

let isRunning = false;

function buildActivity(): RpcActivityInput {
  const buttons: { label: string; url: string }[] = [];
  if (settings.store.buttonLabel && settings.store.buttonUrl) {
    buttons.push({ label: settings.store.buttonLabel, url: settings.store.buttonUrl });
  }
  return {
    name: settings.store.appName || "DiscordSunrise",
    activity_type: Number(settings.store.activityType) || 0,
    details: settings.store.details || null,
    state: settings.store.state || null,
    start_ms: Date.now(),
    end_ms: null,
    large_image_key: settings.store.largeImageKey || null,
    large_image_text: settings.store.largeImageText || null,
    buttons: buttons.length > 0 ? buttons : undefined,
  };
}

function syncActivity(ctx: SunriseClient): void {
  try {
    if (!settings.store.enabled) {
      ctx.rpc.clearActivity();
      return;
    }
    ctx.rpc.setActivity(buildActivity());
  } catch {
  }
}

export default definePlugin({
  id: "custom-rpc",
  name: "CustomRPC",
  version: "1.0.1",
  description: "Publishes a customizable Rich Presence activity via the local Discord IPC bridge.",
  authors: ["Sunrise"],
  permissions: ["LOCAL_IPC", "COMMANDS"],
  settings,

  start(ctx) {
    isRunning = true;
    syncActivity(ctx);

    const offCmd = ctx.commands.register(
      {
        name: "rpc",
        description: "Update, clear, or inspect CustomRPC presence.",
        options: [
          {
            name: "action",
            description: "What to do with the activity",
            option_type: "String",
            required: true,
            choices: [
              { name: "set", value: "set" },
              { name: "clear", value: "clear" },
              { name: "status", value: "status" },
            ],
          },
          { name: "details", description: "Details line text", option_type: "String", required: false },
          { name: "state", description: "State line text", option_type: "String", required: false },
        ],
      },
      (_inv, args) => {
        const action = typeof args.action === "string" ? args.action.toLowerCase() : "status";
        if (action === "clear") {
          settings.set("enabled", false);
          ctx.rpc.clearActivity();
          return { ok: true, reply_text: "CustomRPC cleared.", send_content: null };
        }
        if (action === "set") {
          if (typeof args.details === "string") settings.set("details", args.details);
          if (typeof args.state === "string") settings.set("state", args.state);
          settings.set("enabled", true);
          syncActivity(ctx);
          return {
            ok: true,
            reply_text: `CustomRPC set to "${settings.store.details}" / "${settings.store.state}".`,
            send_content: null,
          };
        }
        return {
          ok: true,
          reply_text: settings.store.enabled
            ? `Active: ${settings.store.appName} — ${settings.store.details} (${settings.store.state})`
            : "CustomRPC is disabled.",
          send_content: null,
        };
      },
    );

    return () => {
      isRunning = false;
      offCmd();
      try {
        ctx.rpc.clearActivity();
      } catch {
      }
    };
  },

  onSettingChange(_key, _value, ctx) {
    if (!isRunning) return;
    syncActivity(ctx);
  },
});
