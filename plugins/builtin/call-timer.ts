import { OptionType, definePlugin, definePluginSettings, ui, type CurrentCall } from "@sunrise/sdk";

export const settings = definePluginSettings({
  notifyOnLeave: {
    type: OptionType.BOOLEAN,
    title: "Show the time when you leave",
    description: "Tells you how long you were in the call.",
    default: false,
  },
});

/** The row in Discord's voice panel that says "Voice Connected". */
const STATUS_LINE = "#rtc-status-line";
const CLOCK_ID = "call-timer:clock";

/** `3:07`, or `1:02:45` from an hour on, like Discord and `ui.clock` write it. */
export function formatDuration(ms: number): string {
  const seconds = Math.max(0, Math.floor(ms / 1000));
  const minutes = Math.floor(seconds / 60);
  const pad = (n: number) => String(n).padStart(2, "0");
  if (minutes < 60) return `${minutes}:${pad(seconds % 60)}`;
  return `${Math.floor(minutes / 60)}:${pad(minutes % 60)}:${pad(seconds % 60)}`;
}

const timeSince = (call: CurrentCall) => formatDuration(Date.now() - call.since_ms);

export default definePlugin({
  id: "call-timer",
  name: "CallTimer",
  version: "1.0.0",
  description: "Shows how long you have been in a voice call.",
  authors: ["Sunrise"],
  permissions: ["GATEWAY_LISTEN", "STORE_READ", "UI_SLOTS", "COMMANDS"],
  subscribedEvents: ["VOICE_STATE_UPDATE"],
  settings,

  start(ctx) {
    let shown: CurrentCall | null = null;

    const refresh = () => {
      const call = ctx.store.currentCall();
      if (call?.channel_id === shown?.channel_id && call?.since_ms === shown?.since_ms) return;
      if (call) {
        const clock = ui.clock({
          from: 0,
          at: call.since_ms,
          style: { fg: "text-subtle", font_size: 12, font_weight: 500, flex_shrink: 0 },
        });
        ctx.gui.append(STATUS_LINE, clock, CLOCK_ID);
      } else {
        ctx.gui.removeRule(CLOCK_ID);
        if (shown && settings.store.notifyOnLeave) {
          ctx.notices.info(`You were in the call for ${timeSince(shown)}`, 4000);
        }
      }
      shown = call;
    };

    refresh();
    const offVoice = ctx.gateway.on("VOICE_STATE_UPDATE", (state) => {
      if (String(state.user_id) !== ctx.store.currentUserId()) return;
      // The store knows about it once all plugins have seen the event, and one of them can be slow.
      for (const ms of [50, 1000]) ctx.timers.after(ms, refresh);
    });

    const offCommand = ctx.commands.register(
      {
        name: "calltimer",
        description: "Shows how long you have been in the call.",
        options: [],
      },
      () => {
        const call = ctx.store.currentCall();
        const reply = call ? `You have been in the call for ${timeSince(call)}.` : "You are not in a call.";
        return { ok: true, reply_text: reply, send_content: null };
      },
    );

    return () => {
      offVoice();
      offCommand();
      ctx.gui.removeRule(CLOCK_ID);
    };
  },
});
