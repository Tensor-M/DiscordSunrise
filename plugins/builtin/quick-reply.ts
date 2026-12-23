import { OptionType, definePlugin, definePluginSettings } from "@sunrise/sdk";

export const settings = definePluginSettings({
  ping: {
    type: OptionType.BOOLEAN,
    title: "Ping the author",
    description: "Start replies with the mention on. You can still switch it in the reply bar.",
    default: true,
  },
});

export default definePlugin({
  id: "quick-reply",
  name: "QuickReply",
  version: "1.0.0",
  description: "Reply to messages with Ctrl+Up and Ctrl+Down.",
  authors: ["Sunrise"],
  permissions: ["KEYBINDS", "MESSAGE_BOX"],
  subscribedEvents: [],
  settings,

  start(ctx) {
    const offOlder = ctx.keybinds.register(
      { action_id: "quick-reply.older", label: "Reply to the message above", shortcut: "ctrl-up" },
      () => ctx.chat.moveReply("older", { ping: settings.store.ping }),
    );
    const offNewer = ctx.keybinds.register(
      { action_id: "quick-reply.newer", label: "Reply to the message below", shortcut: "ctrl-down" },
      () => ctx.chat.moveReply("newer", { ping: settings.store.ping }),
    );
    return () => {
      offOlder();
      offNewer();
    };
  },
});
