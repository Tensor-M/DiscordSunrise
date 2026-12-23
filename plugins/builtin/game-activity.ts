import { OptionType, definePlugin, definePluginSettings, ui, type SunriseClient } from "@sunrise/sdk";

export const settings = definePluginSettings({
  position: {
    type: OptionType.SELECT,
    title: "Button position",
    description: "Where the button is.",
    default: "message-box",
    options: [
      { label: "In the message box", value: "message-box", default: true },
      { label: "Next to mute and deafen", value: "user-panel" },
    ],
  },
});

const BUTTON_ID = "game-activity-toggle";
/** Discord's row with mute, deafen and the settings. */
const USER_PANEL_BUTTONS = "#buttons";
const MAX_WAIT_MS = 5000;

const CONTROLLER_SVG =
  '<svg xmlns="http://www.w3.org/2000/svg" fill="none" viewBox="0 0 24 24" width="24" height="24"><path fill="#000" fill-rule="evenodd" d="M20.97 4.06c0 .18.08.35.24.43.55.28.9.82 1.04 1.42.3 1.24.75 3.7.75 7.09v4.91a3.09 3.09 0 0 1-5.85 1.38l-1.76-3.51a1.09 1.09 0 0 0-1.23-.55c-.57.13-1.36.27-2.16.27s-1.6-.14-2.16-.27c-.49-.11-1 .1-1.23.55l-1.76 3.51A3.09 3.09 0 0 1 1 17.91V13c0-3.38.46-5.85.75-7.1.15-.6.49-1.13 1.04-1.4a.47.47 0 0 0 .24-.44c0-.7.48-1.32 1.2-1.47l2.93-.62c.5-.1 1 .06 1.36.4.35.34.78.71 1.28.68a42.4 42.4 0 0 1 4.4 0c.5.03.93-.34 1.28-.69.35-.33.86-.5 1.36-.39l2.94.62c.7.15 1.19.78 1.19 1.47ZM20 7.5a1.5 1.5 0 1 1-3 0 1.5 1.5 0 0 1 3 0ZM15.5 12a1.5 1.5 0 1 0 0-3 1.5 1.5 0 0 0 0 3ZM5 7a1 1 0 0 1 2 0v1h1a1 1 0 0 1 0 2H7v1a1 1 0 1 1-2 0v-1H4a1 1 0 1 1 0-2h1V7Z" clip-rule="evenodd"/></svg>';

const CONTROLLER_SLASH_SVG =
  '<svg xmlns="http://www.w3.org/2000/svg" fill="none" viewBox="0 0 24 24" width="24" height="24"><clipPath id="sides"><path d="M0 0h20L0 20V0ZM24 24H4L24 4v20Z"/></clipPath><path fill="#000" d="M1.3 21.3a1 1 0 1 0 1.4 1.4l20-20a1 1 0 0 0-1.4-1.4l-20 20Z"/><path fill="#000" fill-rule="evenodd" d="M20.97 4.06c0 .18.08.35.24.43.55.28.9.82 1.04 1.42.3 1.24.75 3.7.75 7.09v4.91a3.09 3.09 0 0 1-5.85 1.38l-1.76-3.51a1.09 1.09 0 0 0-1.23-.55c-.57.13-1.36.27-2.16.27s-1.6-.14-2.16-.27c-.49-.11-1 .1-1.23.55l-1.76 3.51A3.09 3.09 0 0 1 1 17.91V13c0-3.38.46-5.85.75-7.1.15-.6.49-1.13 1.04-1.4a.47.47 0 0 0 .24-.44c0-.7.48-1.32 1.2-1.47l2.93-.62c.5-.1 1 .06 1.36.4.35.34.78.71 1.28.68a42.4 42.4 0 0 1 4.4 0c.5.03.93-.34 1.28-.69.35-.33.86-.5 1.36-.39l2.94.62c.7.15 1.19.78 1.19 1.47ZM20 7.5a1.5 1.5 0 1 1-3 0 1.5 1.5 0 0 1 3 0ZM15.5 12a1.5 1.5 0 1 0 0-3 1.5 1.5 0 0 0 0 3ZM5 7a1 1 0 0 1 2 0v1h1a1 1 0 0 1 0 2H7v1a1 1 0 1 1-2 0v-1H4a1 1 0 1 1 0-2h1V7Z" clip-path="url(#sides)" clip-rule="evenodd"/></svg>';

let icons = { on: "", off: "" };
/** Set from the click until Discord has changed it. */
let stopWaiting: (() => void) | null = null;

function tooltipFor(isShown: boolean | null): string {
  if (isShown === null) return "Share my activity (not available right now)";
  return isShown ? "Stop sharing my activity" : "Share my activity";
}

function toggle(ctx: SunriseClient): void {
  if (stopWaiting) return;
  const isShown = ctx.account.getShowActivity();
  if (isShown === null) {
    ctx.notices.warning("Not available right now. This works while one account is open.", 4000);
    return;
  }
  ctx.account.setShowActivity(!isShown);
  stopWaiting = ctx.timers.after(MAX_WAIT_MS, () => {
    stopWaiting = null;
    ctx.notices.error("Discord did not change whether you share your activity", 4000);
  });
}

function drawButton(ctx: SunriseClient): void {
  const isShown = ctx.account.getShowActivity();
  const isOff = isShown === false;
  const tooltip = tooltipFor(isShown);
  const onClick = () => toggle(ctx);
  if (settings.store.position === "user-panel") {
    const color = isOff ? "icon-feedback-critical" : "interactive-text-default";
    const icon = ui.icon(isOff ? icons.off : icons.on, { style: { width: 20, fg: color } });
    const style = {
      width: 32,
      height: 32,
      radius: 8,
      alignItems: "center",
      justifyContent: "center",
      hover: { bg: "interactive-background-hover" },
    };
    ctx.gui.prepend(USER_PANEL_BUTTONS, ui.row({ key: BUTTON_ID, tooltip, onClick, style }, icon), BUTTON_ID);
    return;
  }
  ctx.gui.mountChatbarButton({
    id: BUTTON_ID,
    icon: icons.on,
    activeIcon: icons.off,
    active: isOff,
    tooltip,
    onClick,
  });
}

function removeButton(ctx: SunriseClient): void {
  ctx.gui.removeRule(BUTTON_ID);
  ctx.gui.unmountChatbarButton(BUTTON_ID);
}

export default definePlugin({
  id: "game-activity",
  name: "GameActivityToggle",
  version: "1.0.0",
  description: "Shows or hides what you are playing with one click.",
  authors: ["Sunrise"],
  permissions: ["ACCOUNT_ACTIONS", "UI_SLOTS"],
  subscribedEvents: [],
  settings,

  start(ctx) {
    icons = {
      on: ctx.gui.registerSvgIcon("controller", CONTROLLER_SVG),
      off: ctx.gui.registerSvgIcon("controller-slash", CONTROLLER_SLASH_SVG),
    };
    const offChange = ctx.account.onShowActivityChange(() => {
      stopWaiting?.();
      stopWaiting = null;
      drawButton(ctx);
    });
    drawButton(ctx);
    return () => {
      offChange();
      stopWaiting?.();
      stopWaiting = null;
      removeButton(ctx);
    };
  },

  onSettingChange(key, value, ctx) {
    if (key !== "position") return;
    settings.set("position", value === "user-panel" ? "user-panel" : "message-box");
    removeButton(ctx);
    drawButton(ctx);
  },
});
