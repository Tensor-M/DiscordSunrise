import {
  definePlugin as defineSunrisePlugin,
  type PluginSettings,
  type SettingsDefMap,
  type SunriseClient,
  type SunrisePlugin,
  type VNode,
} from "@sunrise/sdk";
import {
  Badges,
  ChatButtons,
  Commands,
  HeaderBar,
  MessageAccessories,
  MessageDecorations,
  MessageEvents,
  MessagePopover,
  ServerList,
  UserArea,
  type PreEditListener,
  type PreSendListener,
  type VencordCommand,
} from "./apis.ts";
import type { DevEntry } from "./devs.ts";

export interface VencordPluginDef<S extends SettingsDefMap = SettingsDefMap> {
  name: string;
  description: string;
  authors?: (DevEntry | string)[];
  permissions?: string[];
  settings?: PluginSettings<S>;
  managedStyle?: string;
  commands?: VencordCommand[];
  onBeforeMessageSend?: PreSendListener;
  onBeforeMessageEdit?: PreEditListener;
  renderMessageAccessory?: (props: any) => VNode | null;
  renderMessageDecoration?: (props: any) => VNode | null;
  renderChatBarButton?: (props: any) => VNode | null;
  renderHeaderBarButton?: (props: any) => VNode | null;
  renderUserAreaButton?: (props: any) => VNode | null;
  renderUserAreaPanel?: (props: any) => VNode | null;
  renderServerListItem?: (props: any) => VNode | null;
  renderMessagePopoverButton?: (props: any) => VNode | null;
  badges?: { id: string; render: (props: any) => VNode | null }[];
  flux?: Record<string, (event: any) => void>;
  start?(ctx?: SunriseClient): void | (() => void);
  stop?(): void;
}

const DEFAULT_PERMISSIONS = [
  "STORE_READ",
  "UI_SLOTS",
  "STYLESHEETS",
  "COMMANDS",
  "STORAGE_KV",
];

export default function definePlugin<S extends SettingsDefMap = SettingsDefMap>(
  def: VencordPluginDef<S>,
): SunrisePlugin<S> {
  const disposers: (() => void)[] = [];
  let started = false;
  const authors = (def.authors ?? []).map((a) => (typeof a === "string" ? a : a.name));

  const drainDisposers = (): unknown[] => {
    const errors: unknown[] = [];
    while (disposers.length > 0) {
      const fn = disposers.pop();
      if (!fn) continue;
      try {
        fn();
      } catch (err) {
        errors.push(err);
      }
    }
    return errors;
  };

  return defineSunrisePlugin({
    name: def.name,
    description: def.description,
    authors,
    permissions: def.permissions ?? [
      ...DEFAULT_PERMISSIONS,
      ...(def.flux ? ["GATEWAY_LISTEN"] : []),
      ...(def.onBeforeMessageSend || def.onBeforeMessageEdit ? ["MESSAGE_SEND"] : []),
    ],
    subscribedEvents: def.flux ? Object.keys(def.flux) : undefined,
    settings: def.settings,
    managedStyle: def.managedStyle,
    start(ctx) {
      if (started) return;
      try {
        if (def.commands) {
          for (const cmd of def.commands) {
            disposers.push(Commands.registerCommand(cmd, ctx.pluginId));
          }
        }
        if (def.onBeforeMessageSend) {
          disposers.push(MessageEvents.addPreSendListener(def.onBeforeMessageSend));
        }
        if (def.onBeforeMessageEdit) {
          disposers.push(MessageEvents.addPreEditListener(def.onBeforeMessageEdit));
        }
        if (def.renderMessageAccessory) {
          disposers.push(MessageAccessories.add(ctx.pluginId, def.renderMessageAccessory));
        }
        if (def.renderMessageDecoration) {
          disposers.push(MessageDecorations.add(ctx.pluginId, def.renderMessageDecoration));
        }
        if (def.renderMessagePopoverButton) {
          disposers.push(MessagePopover.add(ctx.pluginId, def.renderMessagePopoverButton));
        }
        if (def.renderChatBarButton) {
          disposers.push(ChatButtons.add(ctx.pluginId, def.renderChatBarButton));
        }
        if (def.renderHeaderBarButton) {
          disposers.push(HeaderBar.add(ctx.pluginId, def.renderHeaderBarButton));
        }
        if (def.renderUserAreaButton) {
          disposers.push(UserArea.buttons.add(ctx.pluginId, def.renderUserAreaButton));
        }
        if (def.renderUserAreaPanel) {
          disposers.push(UserArea.panels.add(ctx.pluginId, def.renderUserAreaPanel));
        }
        if (def.renderServerListItem) {
          disposers.push(ServerList.add(ctx.pluginId, def.renderServerListItem));
        }
        if (def.badges) {
          for (const badge of def.badges) {
            disposers.push(Badges.add(badge.id, badge.render));
          }
        }
        if (def.flux) {
          for (const [eventName, handler] of Object.entries(def.flux)) {
            disposers.push(
              ctx.gateway.on(eventName, (payload) => {
                handler(payload);
              }),
            );
          }
        }
        const ret = def.start?.(ctx);
        if (typeof ret === "function") {
          disposers.push(ret);
        }
        started = true;
      } catch (err) {
        drainDisposers();
        started = false;
        throw err;
      }
    },
    stop() {
      if (!started) return;
      started = false;
      const errors = drainDisposers();
      try {
        def.stop?.();
      } catch (err) {
        errors.push(err);
      }
      if (errors.length === 1) {
        throw errors[0];
      }
      if (errors.length > 1) {
        throw new AggregateError(
          errors,
          `Plugin "${def.name}" encountered ${errors.length} errors during stop`,
        );
      }
    },
  });
}
