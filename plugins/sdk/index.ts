export * from "./types.ts";
export { expr, type ExprBuilder } from "./expr.ts";
import { ui as uiCore } from "./ui.ts";
import { createSunriseClient, getRawHost, type GuiClient, type SunriseClient } from "./host.ts";
import type { RawSunriseHost } from "./types.ts";

let cachedHost: RawSunriseHost | null = null;
let cachedClient: SunriseClient | null = null;

function guiClient(): GuiClient {
  const host = getRawHost();
  if (host !== cachedHost || !cachedClient) {
    cachedHost = host;
    cachedClient = createSunriseClient();
  }
  return cachedClient.gui;
}

const guiFacade: GuiClient = {
  decorate: (prefix, draw, options) => guiClient().decorate(prefix, draw, options),
  replaceStatusDots: (draw) => guiClient().replaceStatusDots(draw),
  canReplaceStatusDots: () => guiClient().canReplaceStatusDots(),
  showMenuTranslate: (onClick) => guiClient().showMenuTranslate(onClick),
  addMessageMenuItem: (options) => guiClient().addMessageMenuItem(options),
  prepend: (selector, tree, ruleId) => guiClient().prepend(selector, tree, ruleId),
  append: (selector, tree, ruleId) => guiClient().append(selector, tree, ruleId),
  insertBefore: (selector, name, tree, ruleId) => guiClient().insertBefore(selector, name, tree, ruleId),
  replaceChildren: (selector, tree, ruleId) => guiClient().replaceChildren(selector, tree, ruleId),
  removeChildren: (selector, ruleId) => guiClient().removeChildren(selector, ruleId),
  hide: (selector, ruleId) => guiClient().hide(selector, ruleId),
  patchStyle: (selector, style, ruleId) => guiClient().patchStyle(selector, style, ruleId),
  removeRule: (ruleId) => guiClient().removeRule(ruleId),
  registerSvgAsset: (assetPath, svgSource) => guiClient().registerSvgAsset(assetPath, svgSource),
  registerSvgIcon: (name, svgXml) => guiClient().registerSvgIcon(name, svgXml),
  addChatbarButton: (opts) => guiClient().addChatbarButton(opts),
  removeChatbarButton: (buttonId) => guiClient().removeChatbarButton(buttonId),
  mountChatbarButton: (opts) => guiClient().mountChatbarButton(opts),
  updateChatbarButton: (opts) => guiClient().updateChatbarButton(opts),
  unmountChatbarButton: (buttonId) => guiClient().unmountChatbarButton(buttonId),
  mountTitleBarButton: (opts) => guiClient().mountTitleBarButton(opts),
  updateTitleBarButton: (opts) => guiClient().updateTitleBarButton(opts),
  unmountTitleBarButton: (buttonId) => guiClient().unmountTitleBarButton(buttonId),
  addContextMenuItem: (opts) => guiClient().addContextMenuItem(opts),
  canAddContextMenuItem: (menu) => guiClient().canAddContextMenuItem(menu),
  registerSettingsSection: (opts) => guiClient().registerSettingsSection(opts),
  openModal: (opts) => guiClient().openModal(opts),
  closeModal: (modalId) => guiClient().closeModal(modalId),
  clearAll: () => guiClient().clearAll(),
};

export const ui = Object.assign({}, uiCore, { gui: guiFacade });

export {
  Fragment,
  allocateHandlerId,
  bindLocal,
  bindSetting,
  flattenTree,
  h,
  normalizeEdges,
  normalizeStyle,
  parseColor,
  replaceTreeOp,
  resetHandlerIds,
  type ButtonProps,
  type CardProps,
  type CheckboxProps,
  type ClockProps,
  type FlattenedTree,
  type MarkdownProps,
  type ProgressProps,
  type RadioProps,
  type SelectProps,
  type SliderProps,
  type SpinnerProps,
  type SwitchProps,
  type TabItemDef,
  type TabsProps,
  type TextInputProps,
  type TimeBarProps,
  type VNode,
  type VNodeChild,
  type VNodeProps,
  type VNodeStyle,
} from "./ui.ts";
export {
  OptionType,
  definePluginSettings,
  toPluginSettingDefs,
  type OptionTypeValue,
  type PluginSettings,
  type SelectOptionDef,
  type SettingOptionDef,
  type SettingsDefMap,
} from "./settings.ts";
export {
  createSunriseClient,
  getRawHost,
  hasRawHost,
  setSunriseHost,
  type ChatbarButtonOptions,
  type ChatClient,
  type CommandsClient,
  type EndpointRuleOptions,
  type FetchOptions,
  type FetchResponse,
  type GatewayClient,
  type GuiClient,
  type KeybindsClient,
  type MetaClient,
  type MountChatbarButtonOptions,
  type MountTemplateInput,
  type NetClient,
  type NoticesClient,
  type OpenModalOptions,
  type RestClient,
  type RpcClient,
  type SecretsClient,
  type SettingsSectionOptions,
  type SlotsClient,
  type StorageClient,
  type StoreClient,
  type StylesClient,
  type SunriseClient,
} from "./host.ts";
export type * from "./api/account.ts";
export type * from "./api/context-menu.ts";
export type * from "./api/expressions.ts";
export type * from "./api/decorate.ts";
export type * from "./api/loaded.ts";
export type * from "./api/media.ts";
export type * from "./api/outgoing.ts";
export type * from "./api/presences.ts";
export type * from "./api/timers.ts";
export type * from "./api/title-bar.ts";
export type * from "./api/voice.ts";
export {
  definePlugin,
  slugifyPluginId,
  type PluginDefinition,
  type SunrisePlugin,
} from "./plugin.ts";
