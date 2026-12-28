import {
  OptionType,
  definePlugin,
  definePluginSettings,
  type DeleteKey,
  type SunriseClient,
} from "@sunrise/sdk";

export const settings = definePluginSettings({
  key: {
    type: OptionType.SELECT,
    title: "Key to hold",
    description: "Backspace also erases text in the message box. Delete keeps it if the cursor is at the end.",
    default: "backspace",
    options: [
      { label: "Backspace", value: "backspace", default: true },
      { label: "Delete", value: "delete" },
    ],
  },
});

let stopDeleting: (() => void) | null = null;

function deleteOnClick(ctx: SunriseClient): void {
  try {
    stopDeleting = ctx.chat.deleteOnClick(settings.store.key as DeleteKey);
  } catch {
    ctx.notices.error("QuickDelete does not work in this version of Discord");
  }
}

export default definePlugin({
  id: "quick-delete",
  name: "QuickDelete",
  version: "1.0.0",
  description: "Hold Backspace and click a message to delete it.",
  authors: ["Sunrise"],
  permissions: ["MESSAGE_DELETE"],
  subscribedEvents: [],
  settings,

  start(ctx) {
    deleteOnClick(ctx);
    return () => {
      stopDeleting?.();
      stopDeleting = null;
    };
  },

  onSettingChange(_key, _value, ctx) {
    if (stopDeleting) deleteOnClick(ctx);
  },
});
