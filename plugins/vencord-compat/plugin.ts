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
  ContextMenu,
  HeaderBar,
  MessageAccessories,
  MessageDecorations,
  MessagePopover,
  ServerList,
  UserArea,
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
  contextMenus?: Record<string, (children: VNode[], data: any) => VNode[] | void>;
  renderMessageAccessory?: (props: any) => VNode | null;
  renderMessageDecoration?: (props: any) => VNode | null;
  renderChatBarButton?: (props: any) => VNode | null;
  renderHeaderBarButton?: (props: any) => VNode | null;
  renderUserAreaButton?: (props: any) => VNode | null;
  renderUserAreaPanel?: (props: any) => VNode | null;
  renderServerListItem?: (props: any) => VNode | null;
  renderMessagePopoverButton?: (props: any) => VNode | null;
  badges?: { id: string; render: (props: any) => VNode | null }[];
  start?(ctx?: SunriseClient): void | (() => void);
  stop?(): void;
}

export default function definePlugin<S extends SettingsDefMap = SettingsDefMap>(
  def: VencordPluginDef<S>,
): SunrisePlugin<S> {
  const disposers: (() => void)[] = [];
  const authors = (def.authors ?? []).map((a) => (typeof a === "string" ? a : a.name));

  return defineSunrisePlugin({
    name: def.name,
    description: def.description,
    authors,
    permissions: def.permissions ?? ["STORE_READ", "UI_SLOTS", "STYLESHEETS", "COMMANDS", "STORAGE_KV"],
    settings: def.settings,
    managedStyle: def.managedStyle,
    start(ctx) {
      if (def.commands) {
        for (const cmd of def.commands) {
          disposers.push(Commands.registerCommand(cmd, ctx.pluginId));
        }
      }
      if (def.contextMenus) {
        for (const [navId, patch] of Object.entries(def.contextMenus)) {
          disposers.push(ContextMenu.addContextMenuPatch(navId, patch));
        }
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
      const ret = def.start?.(ctx);
      if (typeof ret === "function") {
        disposers.push(ret);
      }
    },
    stop() {
      while (disposers.length > 0) {
        const fn = disposers.pop();
        fn?.();
      }
      def.stop?.();
    },
  });
}
