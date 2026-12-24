import { OptionType, definePlugin, definePluginSettings, type MarkedRead, type SunriseClient } from "@sunrise/sdk";

export const settings = definePluginSettings({
  includeDMs: {
    type: OptionType.BOOLEAN,
    title: "Include DMs",
    description: "Marks your DMs and group DMs as read too.",
    default: true,
  },
  includeMutedServers: {
    type: OptionType.BOOLEAN,
    title: "Include muted servers",
    description: "Marks servers that you muted as read too.",
    default: true,
  },
});

const BUTTON_ID = "read-all";
const ICON = "icons/DoubleCheckmark.svg";
const TOOLTIP = "Mark everything as read";
const CONFIRM_TOOLTIP = "Click again to mark everything as read";
const CONFIRM_MS = 3000;
const DOUBLE_CLICK_MS = 400;

let question: { canConfirm: boolean; stop: () => void } | null = null;

function count(amount: number, one: string): string {
  return `${amount} ${one}${amount === 1 ? "" : "s"}`;
}

export function describe({ servers, dms }: MarkedRead): string {
  const parts = [servers && count(servers, "server"), dms && count(dms, "DM")].filter(Boolean);
  return parts.length ? `Marking ${parts.join(" and ")} as read` : "You have nothing unread";
}

function reset(ctx: SunriseClient): void {
  if (!question) return;
  question.stop();
  question = null;
  ctx.gui.updateTitleBarButton({ id: BUTTON_ID, danger: false, tooltip: TOOLTIP, onClickOutside: null });
}

function askAgain(ctx: SunriseClient): void {
  const asked = { canConfirm: false, stop: () => timers.forEach((stop) => stop()) };
  const timers = [
    ctx.timers.after(DOUBLE_CLICK_MS, () => (asked.canConfirm = true)),
    ctx.timers.after(CONFIRM_MS, () => reset(ctx)),
  ];
  question = asked;
  ctx.gui.updateTitleBarButton({
    id: BUTTON_ID,
    danger: true,
    tooltip: CONFIRM_TOOLTIP,
    onClickOutside: () => reset(ctx),
  });
}

function markAllRead(ctx: SunriseClient, isActive: () => boolean): void {
  const { includeDMs, includeMutedServers } = settings.store;
  const fail = () => ctx.notices.error("Discord could not mark everything as read", 4000);
  try {
    ctx.account.markAllRead({ dms: includeDMs, mutedServers: includeMutedServers }, (marked) => {
      if (!isActive()) return;
      if (marked) ctx.notices.info(describe(marked), 3000);
      else fail();
    });
  } catch (error) {
    ctx.log("error", String(error));
    if (isActive()) fail();
  }
}

export default definePlugin({
  id: "read-all-notifications",
  name: "ReadAllNotificationsButton",
  version: "1.0.0",
  description: "Adds a button to the title bar that marks every server and DM as read.",
  authors: ["Sunrise"],
  permissions: ["ACCOUNT_ACTIONS", "UI_SLOTS"],
  settings,

  start(ctx) {
    let active = true;
    question = null;
    const unmount = ctx.gui.mountTitleBarButton({
      id: BUTTON_ID,
      icon: ICON,
      tooltip: TOOLTIP,
      onClick: () => {
        if (!active) return;
        if (!question) {
          askAgain(ctx);
        } else if (question.canConfirm) {
          reset(ctx);
          markAllRead(ctx, () => active);
        }
      },
    });
    return () => {
      active = false;
      question?.stop();
      question = null;
      unmount();
    };
  },
});
