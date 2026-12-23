import type { SunriseClient, SunrisePlugin } from "@sunrise/sdk";

type RequestHandler = Parameters<SunriseClient["rest"]["onRequest"]>[0];
type EndpointRule = Parameters<SunriseClient["net"]["setEndpointRule"]>[0];
type ChatbarButton = Parameters<SunriseClient["gui"]["mountChatbarButton"]>[0];

export interface ShownButton {
  svg: string;
  tooltip: string;
  isActive: boolean;
  click(): void;
}

export interface PreviewHostEvents {
  onButtonsChange(buttons: ShownButton[]): void;
  onNotice(text: string): void;
}

/**
 * Stands in for Sunrise so that plugins from plugins/builtin can run on this page. It has what
 * changing requests and a chat bar button need. A plugin that needs more fails when it starts.
 */
export class PreviewHost {
  private readonly requestHandlers = new Set<RequestHandler>();
  private readonly rules = new Map<string, EndpointRule>();
  private readonly buttons = new Map<string, ChatbarButton>();
  private readonly icons = new Map<string, string>();

  constructor(private readonly events: PreviewHostEvents) {}

  start(plugin: SunrisePlugin<any>): void {
    plugin.start(this.client as unknown as SunriseClient);
  }

  /** The request as it would leave the PC, or null if a plugin stopped it. */
  send(method: string, path: string, body: string | null = null): { body: string | null } | null {
    for (const rule of this.rules.values()) {
      const pattern = new RegExp(`^${rule.pathPattern.replaceAll("*", "[^/]+")}$`);
      if (rule.action === "drop" && rule.method === method && pattern.test(path)) return null;
    }
    let request = { method, path, headers: {}, body } as Parameters<RequestHandler>[0];
    for (const handler of this.requestHandlers) {
      const outcome = handler(request);
      if (outcome === false || outcome === "cancel") return null;
      if (outcome) request = outcome;
    }
    return { body: request.body as string | null };
  }

  private readonly client = {
    rest: {
      onRequest: (handler: RequestHandler) => {
        this.requestHandlers.add(handler);
        return () => this.requestHandlers.delete(handler);
      },
    },
    net: {
      setEndpointRule: (rule: EndpointRule) => {
        this.rules.set(rule.id, rule);
        return () => this.rules.delete(rule.id);
      },
      removeEndpointRule: (id: string) => this.rules.delete(id),
    },
    gui: {
      registerSvgIcon: (name: string, svg: string) => {
        this.icons.set(name, svg);
        return name;
      },
      mountChatbarButton: (button: ChatbarButton) => this.setButton(button),
      updateChatbarButton: (button: ChatbarButton) => this.setButton(button),
      unmountChatbarButton: (id: string) => this.removeButton(id),
    },
    notices: { info: (text: string) => this.events.onNotice(text) },
    gateway: { on: () => () => {} },
    commands: { register: () => () => {} },
    storage: { get: () => null, set: () => {} },
  };

  private setButton(button: ChatbarButton): () => void {
    this.buttons.set(button.id, { ...this.buttons.get(button.id), ...button });
    this.showButtons();
    return () => this.removeButton(button.id);
  }

  private removeButton(id: string): void {
    this.buttons.delete(id);
    this.showButtons();
  }

  private showButtons(): void {
    this.events.onButtonsChange(
      [...this.buttons.values()].map((button) => ({
        svg: this.icons.get(String(button.active ? (button.activeIcon ?? button.icon) : button.icon)) ?? "",
        tooltip: button.tooltip ?? "",
        isActive: Boolean(button.active),
        click: () => {
          if (typeof button.onClick === "function") button.onClick("Click");
        },
      })),
    );
  }
}
