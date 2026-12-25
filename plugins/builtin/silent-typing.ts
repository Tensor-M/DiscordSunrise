import { OptionType, definePlugin, definePluginSettings, type SunriseClient } from "@sunrise/sdk";

export const settings = definePluginSettings({
  enabled: {
    type: OptionType.BOOLEAN,
    title: "Suppress typing indicator",
    description: "Cancels outbound POST /channels/*/typing requests.",
    default: true,
  },
  showChatbarButton: {
    type: OptionType.BOOLEAN,
    title: "Show chatbar toggle button",
    description: "Adds a SilentTyping toggle button to the message composer toolbar.",
    default: true,
  },
  buttonAnchor: {
    type: OptionType.SELECT,
    title: "Chatbar button position",
    description: "Choose where the SilentTyping icon mounts inside the composer.",
    default: "left-of-gift",
    options: [
      { label: "Left of Gift (Default)", value: "left-of-gift", default: true },
      { label: "Right of Emoji", value: "right-of-emoji" },
    ],
  },
  showNoticeOnBlock: {
    type: OptionType.BOOLEAN,
    title: "Show notice on block",
    description: "Tells you with a toast each time Discord wanted to show that you are typing.",
    default: false,
  },
});

const TYPING_PATH_RE = /\/channels\/\d+\/typing(?:\?|$)/i;
const CHATBAR_BTN_ID = "silent-typing-toggle";
const ENDPOINT_RULE_ID = "silent-typing:drop-typing";
const TYPING_PATH_PATTERN = "/channels/*/typing";

const KEYBOARD_SVG =
  '<svg xmlns="http://www.w3.org/2000/svg" fill="none" viewBox="0 0 24 24" width="24" height="24"> <path fill="#000" fill-rule="evenodd" d="M4 4a3 3 0 0 0-3 3v10a3 3 0 0 0 3 3h16a3 3 0 0 0 3-3V7a3 3 0 0 0-3-3H4Zm-.5 3a.5.5 0 0 0-.5.5v1c0 .28.22.5.5.5h1a.5.5 0 0 0 .5-.5v-1a.5.5 0 0 0-.5-.5h-1Zm4 0a.5.5 0 0 0-.5.5v1c0 .28.22.5.5.5h1a.5.5 0 0 0 .5-.5v-1a.5.5 0 0 0-.5-.5h-1ZM7 11.5c0-.28.22-.5.5-.5h1c.28 0 .5.22.5.5v1a.5.5 0 0 1-.5.5h-1a.5.5 0 0 1-.5-.5v-1ZM3.5 11a.5.5 0 0 0-.5.5v1c0 .28.22.5.5.5h1a.5.5 0 0 0 .5-.5v-1a.5.5 0 0 0-.5-.5h-1ZM11 7.5c0-.28.22-.5.5-.5h1c.28 0 .5.22.5.5v1a.5.5 0 0 1-.5.5h-1a.5.5 0 0 1-.5-.5v-1Zm.5 3.5a.5.5 0 0 0-.5.5v1c0 .28.22.5.5.5h1a.5.5 0 0 0 .5-.5v-1a.5.5 0 0 0-.5-.5h-1ZM15 7.5c0-.28.22-.5.5-.5h1c.28 0 .5.22.5.5v1a.5.5 0 0 1-.5.5h-1a.5.5 0 0 1-.5-.5v-1Zm.5 3.5a.5.5 0 0 0-.5.5v1c0 .28.22.5.5.5h1a.5.5 0 0 0 .5-.5v-1a.5.5 0 0 0-.5-.5h-1ZM19 7.5c0-.28.22-.5.5-.5h1c.28 0 .5.22.5.5v1a.5.5 0 0 1-.5.5h-1a.5.5 0 0 1-.5-.5v-1Zm.5 3.5a.5.5 0 0 0-.5.5v1c0 .28.22.5.5.5h1a.5.5 0 0 0 .5-.5v-1a.5.5 0 0 0-.5-.5h-1ZM7 15.5c0-.28.22-.5.5-.5h9c.28 0 .5.22.5.5v1a.5.5 0 0 1-.5.5h-9a.5.5 0 0 1-.5-.5v-1Z" clip-rule="evenodd" /> </svg>';

const KEYBOARD_SLASH_SVG =
  '<svg xmlns="http://www.w3.org/2000/svg" fill="none" viewBox="0 0 24 24" width="24" height="24"> <path fill="#000" fill-rule="evenodd" d="M1.3 21.3a1 1 0 1 0 1.4 1.4l20-20a1 1 0 0 0-1.4-1.4l-20 20ZM4 4H14.89A0.5 0.5 0 0 1 15.25 4.85L13.17 6.93A0.25 0.25 0 0 1 13 7H11.5A.5 .5 0 0 0 11 7.5V9A0.25 0.25 0 0 1 10.93 9.17L9.17 10.93A0.25 0.25 0 0 1 9 11H7.5A.5 .5 0 0 0 7 11.5V13A0.25 0.25 0 0 1 6.93 13.17L1.98 18.12A0.5 0.5 0 0 1 1.15 17.93A3 3 0 0 1 1 17V7A3 3 0 0 1 4 4ZM3.5 7H4.5a0.5 0.5 0 0 1 0.5 0.5V8.5a0.5 0.5 0 0 1 -0.5 0.5H3.5a0.5 0.5 0 0 1 -0.5 -0.5V7.5a0.5 0.5 0 0 1 0.5 -0.5ZM7.5 7H8.5a0.5 0.5 0 0 1 0.5 0.5V8.5a0.5 0.5 0 0 1 -0.5 0.5H7.5a0.5 0.5 0 0 1 -0.5 -0.5V7.5a0.5 0.5 0 0 1 0.5 -0.5ZM3.5 11H4.5a0.5 0.5 0 0 1 0.5 0.5V12.5a0.5 0.5 0 0 1 -0.5 0.5H3.5a0.5 0.5 0 0 1 -0.5 -0.5V11.5a0.5 0.5 0 0 1 0.5 -0.5ZM20 20H9.11A0.5 0.5 0 0 1 8.75 19.15L10.83 17.07A0.25 0.25 0 0 1 11 17H16.5A.5 .5 0 0 0 17 16.5V15.5A.5 .5 0 0 0 16.5 15H13.5A0.25 0.25 0 0 1 13.33 14.57L14.83 13.07A0.25 0.25 0 0 1 15 13H16.5A.5 .5 0 0 0 17 12.5V11A0.25 0.25 0 0 1 17.07 10.83L22.02 5.88A0.5 0.5 0 0 1 22.85 6.07A3 3 0 0 1 23 7V17A3 3 0 0 1 20 20ZM19.5 11H20.5a0.5 0.5 0 0 1 0.5 0.5V12.5a0.5 0.5 0 0 1 -0.5 0.5H19.5a0.5 0.5 0 0 1 -0.5 -0.5V11.5a0.5 0.5 0 0 1 0.5 -0.5Z" clip-rule="evenodd" /> </svg>';

let blockedCount = 0;
let keyboardIconPath = "";
let keyboardSlashIconPath = "";
let buttonMounted = false;
let isRunning = false;
let offDropped: (() => void) | null = null;

function tooltipFor(enabled: boolean): string {
  return enabled ? "SilentTyping: ON (typing hidden)" : "SilentTyping: OFF (typing visible)";
}

function anchorFor(value: unknown): "left-of-gift" | "right-of-emoji" {
  return value === "right-of-emoji" ? "right-of-emoji" : "left-of-gift";
}

function syncEndpointAndButton(client: SunriseClient): void {
  const enabled = Boolean(settings.store.enabled);
  const anchor = anchorFor(settings.store.buttonAnchor);
  client.net.setEndpointRule({
    id: ENDPOINT_RULE_ID,
    method: "POST",
    pathPattern: TYPING_PATH_PATTERN,
    action: enabled ? "drop" : "pass",
  });

  if (enabled) {
    if (!offDropped) {
      offDropped = client.net.onEndpointDropped((req) => {
        if (!settings.store.enabled) return;
        if (isTypingRequest(req.method, req.path)) {
          blockedCount += 1;
          if (settings.store.showNoticeOnBlock) {
            client.notices.info("SilentTyping hid that you are typing", 2000);
          }
        }
      });
    }
  } else if (offDropped) {
    offDropped();
    offDropped = null;
  }

  if (settings.store.showChatbarButton) {
    if (!buttonMounted) {
      client.gui.mountChatbarButton({
        id: CHATBAR_BTN_ID,
        anchor,
        icon: keyboardIconPath,
        activeIcon: keyboardSlashIconPath,
        active: enabled,
        tooltip: tooltipFor(enabled),
        onClick: () => {
          const next = !settings.store.enabled;
          settings.set("enabled", next);
          syncEndpointAndButton(client);
          client.notices.info(
            next ? "Others can't see you typing" : "Others can see you typing",
            2000,
          );
        },
      });
      buttonMounted = true;
    } else {
      client.gui.updateChatbarButton({
        id: CHATBAR_BTN_ID,
        anchor,
        icon: keyboardIconPath,
        activeIcon: keyboardSlashIconPath,
        active: enabled,
        tooltip: tooltipFor(enabled),
      });
    }
  } else if (buttonMounted) {
    client.gui.unmountChatbarButton(CHATBAR_BTN_ID);
    buttonMounted = false;
  }
}

export function isTypingRequest(method: string, path: string): boolean {
  return method.toUpperCase() === "POST" && TYPING_PATH_RE.test(path);
}

export function getBlockedTypingCount(): number {
  return blockedCount;
}

export default definePlugin({
  id: "silent-typing",
  name: "SilentTyping",
  version: "1.0.2",
  description: "Prevents Discord from broadcasting your typing status in channels and DMs.",
  authors: ["Sunrise"],
  permissions: ["REST_INTERCEPT", "COMMANDS", "UI_SLOTS"],
  settings,

  start(ctx) {
    isRunning = true;
    blockedCount = 0;
    buttonMounted = false;
    offDropped = null;
    keyboardIconPath = ctx.gui.registerSvgIcon("keyboard", KEYBOARD_SVG);
    keyboardSlashIconPath = ctx.gui.registerSvgIcon("keyboard-slash", KEYBOARD_SLASH_SVG);
    syncEndpointAndButton(ctx);

    const offCmd = ctx.commands.register(
      {
        name: "silenttyping",
        description: "Toggle or inspect SilentTyping suppression status.",
        options: [
          {
            name: "state",
            description: "Turn it on or off, or show the status",
            option_type: "String",
            required: false,
            choices: [
              { name: "on", value: "on" },
              { name: "off", value: "off" },
              { name: "status", value: "status" },
            ],
          },
        ],
      },
      (_inv, args) => {
        const state = typeof args.state === "string" ? args.state.toLowerCase() : "status";
        if (state === "on") {
          settings.set("enabled", true);
          syncEndpointAndButton(ctx);
          return { ok: true, reply_text: "SilentTyping enabled.", send_content: null };
        }
        if (state === "off") {
          settings.set("enabled", false);
          syncEndpointAndButton(ctx);
          return { ok: true, reply_text: "SilentTyping disabled.", send_content: null };
        }
        return {
          ok: true,
          reply_text: `SilentTyping is ${settings.store.enabled ? "enabled" : "disabled"} (${blockedCount} blocked).`,
          send_content: null,
        };
      },
    );

    return () => {
      isRunning = false;
      offDropped?.();
      offDropped = null;
      offCmd();
      ctx.gui.unmountChatbarButton(CHATBAR_BTN_ID);
      buttonMounted = false;
      ctx.net.removeEndpointRule(ENDPOINT_RULE_ID);
    };
  },

  onSettingChange(key, value, ctx) {
    if (key === "enabled") {
      settings.set("enabled", Boolean(value));
    } else if (key === "showChatbarButton") {
      settings.set("showChatbarButton", Boolean(value));
    } else if (key === "buttonAnchor") {
      settings.set("buttonAnchor", anchorFor(value));
    } else {
      return;
    }
    if (!isRunning) return;
    syncEndpointAndButton(ctx);
  },
});
