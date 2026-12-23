import type { SunrisePlugin } from "@sunrise/sdk";
import clearUrls from "@plugins/clear-urls.ts";
import sendTimestamps from "@plugins/send-timestamps.ts";
import silentTyping from "@plugins/silent-typing.ts";
import textReplace from "@plugins/text-replace.ts";
import { renderDiscordText } from "./discord-text.ts";
import { PreviewHost, type ShownButton } from "./preview-host.ts";

const PLUGINS: SunrisePlugin<any>[] = [silentTyping, clearUrls, sendTimestamps, textReplace];
const CHANNEL = "/channels/1";
const TYPING_SHOWN_MS = 5000;
const NOTICE_SHOWN_MS = 2400;

export function startChatPreview(root: HTMLElement): void {
  const input = root.querySelector<HTMLTextAreaElement>("textarea")!;
  const message = root.querySelector<HTMLElement>("[data-message]")!;
  const typing = root.querySelector<HTMLElement>("[data-typing]")!;
  const buttons = root.querySelector<HTMLElement>("[data-chatbar-buttons]")!;
  const notice = root.querySelector<HTMLElement>("[data-notice]")!;
  let typingTimer = 0;
  let noticeTimer = 0;

  const host = new PreviewHost({
    onButtonsChange(shown) {
      buttons.replaceChildren(...shown.map(createButton));
    },
    onNotice(text) {
      notice.textContent = text;
      notice.classList.add("is-shown");
      clearTimeout(noticeTimer);
      noticeTimer = window.setTimeout(() => notice.classList.remove("is-shown"), NOTICE_SHOWN_MS);
    },
  });

  function createButton({ svg, tooltip, isActive, click }: ShownButton): HTMLButtonElement {
    const button = document.createElement("button");
    button.type = "button";
    button.title = tooltip;
    button.setAttribute("aria-label", tooltip);
    button.setAttribute("aria-pressed", String(isActive));
    button.innerHTML = svg.replaceAll('fill="#000"', 'fill="currentColor"');
    button.addEventListener("click", () => {
      click();
      buttons.querySelector("button")?.focus();
      showTyping();
    });
    return button;
  }

  function showMessage(): void {
    const sent = host.send("POST", `${CHANNEL}/messages`, JSON.stringify({ content: input.value }));
    const content: string = JSON.parse(sent?.body ?? "{}").content ?? "";
    message.replaceChildren(...renderDiscordText(content));
  }

  function showTyping(): void {
    clearTimeout(typingTimer);
    const isVisible = input.value !== "" && host.send("POST", `${CHANNEL}/typing`) !== null;
    typing.classList.toggle("is-shown", isVisible);
    typingTimer = window.setTimeout(() => typing.classList.remove("is-shown"), TYPING_SHOWN_MS);
  }

  for (const plugin of PLUGINS) {
    const toggle = root.querySelector<HTMLInputElement>(`[data-plugin-switch="${plugin.id}"]`)!;
    if (toggle.checked) host.start(plugin);
    toggle.addEventListener("change", () => {
      if (toggle.checked) host.start(plugin);
      else plugin.stop();
      showMessage();
      if (plugin === silentTyping) showTyping();
    });
  }

  input.addEventListener("input", () => {
    showMessage();
    showTyping();
  });
  showMessage();
}
