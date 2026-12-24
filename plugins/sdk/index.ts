export * from "./types.ts";
export { expr, type ExprBuilder } from "./expr.ts";
import { ui as uiCore } from "./ui.ts";
import { createSunriseClient, type GuiClient } from "./host.ts";

const guiFacade: GuiClient = {
  decorate: (prefix, draw, options) => createSunriseClient().gui.decorate(prefix, draw, options),
  replaceStatusDots: (draw) => createSunriseClient().gui.replaceStatusDots(draw),
  canReplaceStatusDots: () => createSunriseClient().gui.canReplaceStatusDots(),
  prepend: (selector, tree, ruleId) => createSunriseClient().gui.prepend(selector, tree, ruleId),
  append: (selector, tree, ruleId) => createSunriseClient().gui.append(selector, tree, ruleId),
  replaceChildren: (selector, tree, ruleId) => createSunriseClient().gui.replaceChildren(selector, tree, ruleId),
  removeChildren: (selector, ruleId) => createSunriseClient().gui.removeChildren(selector, ruleId),
  hide: (selector, ruleId) => createSunriseClient().gui.hide(selector, ruleId),
  patchStyle: (selector, style, ruleId) => createSunriseClient().gui.patchStyle(selector, style, ruleId),
  removeRule: (ruleId) => createSunriseClient().gui.removeRule(ruleId),
  registerSvgAsset: (assetPath, svgSource) => createSunriseClient().gui.registerSvgAsset(assetPath, svgSource),
  registerSvgIcon: (name, svgXml) => createSunriseClient().gui.registerSvgIcon(name, svgXml),
  addChatbarButton: (opts) => createSunriseClient().gui.addChatbarButton(opts),
  removeChatbarButton: (buttonId) => createSunriseClient().gui.removeChatbarButton(buttonId),
  mountChatbarButton: (opts) => createSunriseClient().gui.mountChatbarButton(opts),
  updateChatbarButton: (opts) => createSunriseClient().gui.updateChatbarButton(opts),
  unmountChatbarButton: (buttonId) => createSunriseClient().gui.unmountChatbarButton(buttonId),
  mountTitleBarButton: (opts) => createSunriseClient().gui.mountTitleBarButton(opts),
  updateTitleBarButton: (opts) => createSunriseClient().gui.updateTitleBarButton(opts),
  unmountTitleBarButton: (buttonId) => createSunriseClient().gui.unmountTitleBarButton(buttonId),
  addContextMenuItem: (opts) => createSunriseClient().gui.addContextMenuItem(opts),
  registerSettingsSection: (opts) => createSunriseClient().gui.registerSettingsSection(opts),
  openModal: (opts) => createSunriseClient().gui.openModal(opts),
  closeModal: (modalId) => createSunriseClient().gui.closeModal(modalId),
  clearAll: () => createSunriseClient().gui.clearAll(),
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
  type ContextMenuItemOptions,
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
export type * from "./api/decorate.ts";
export type * from "./api/loaded.ts";
export type * from "./api/media.ts";
export type * from "./api/outgoing.ts";
export type * from "./api/presences.ts";
export type * from "./api/timers.ts";
export type * from "./api/title-bar.ts";
export type * from "./api/voice.ts";
export {
  createLifecycle,
  type SubscriptionLifecycle,
} from "./lifecycle.ts";
export {
  definePlugin,
  slugifyPluginId,
  type PluginDefinition,
  type SunrisePlugin,
} from "./plugin.ts";
