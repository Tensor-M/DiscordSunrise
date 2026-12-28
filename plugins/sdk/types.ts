import type { RawAccount } from "./api/account.ts";
import type { RawDecorate } from "./api/decorate.ts";
import type { RawExpressions } from "./api/expressions.ts";
import type { RawPresences } from "./api/presences.ts";
import type { RawTitleBar } from "./api/title-bar.ts";
import type { RawLoaded } from "./api/loaded.ts";
import type { RawMedia } from "./api/media.ts";
import type { RawOutgoing } from "./api/outgoing.ts";
import type { RawTimers } from "./api/timers.ts";
import type { RawVoice } from "./api/voice.ts";

export type Snowflake = string;
export type NodeId = number;
export type HandlerId = number;

export const DISCORD_EPOCH = 1420070400000n;

export const CANONICAL_SLOTS = [
  "message.time",
  "username.badges",
  "message.header",
  "message.author",
  "message.accessory",
  "message.row",
  "message.popover",
  "member_list.decorator",
  "channel_list.decorator",
  "chatbar.button",
  "headerbar.action",
  "user_area.panel",
  "user_area.button",
  "server_list.item",
  "profile.badge",
  "context_menu",
  "settings.page",
] as const;

export type SlotId = (typeof CANONICAL_SLOTS)[number] | (string & {});

export type SlotStatus = "ActiveNative" | "DegradedOverlay" | "Unavailable";
export type ScrollPolicy = "Reserve" | "AnchorBelow";
export type FlexDir = "Row" | "Column";
export type NoticeLevel = "Info" | "Success" | "Warning" | "Error";
export type LogLevel = "trace" | "debug" | "info" | "warn" | "error";
export type HttpMethod = "Get" | "Post" | "Put" | "Patch" | "Delete";
export type StyleLayer = 0 | 1 | 2;

export const COLOR_TOKENS = [
  "text.primary",
  "text.muted",
  "text.link",
  "text.positive",
  "text.warning",
  "text.danger",
  "bg.primary",
  "bg.secondary",
  "bg.tertiary",
  "bg.accent",
  "bg.floating",
  "bg.overlay",
  "brand.primary",
  "brand.hover",
  "border.subtle",
  "border.strong",
  "status.online",
  "status.idle",
  "status.dnd",
  "status.offline",
] as const;

export type ColorToken = (typeof COLOR_TOKENS)[number] | (string & {});

export type MotionPreset =
  | "Switch"
  | "Checkbox"
  | "Radio"
  | "Snappy"
  | "Popout"
  | "Tab"
  | "Modal"
  | "Overlay"
  | "Drawer"
  | "Spinner"
  | { CustomSpring: { stiffness: number; damping: number; mass: number } }
  | { CustomBezier: { p1x: number; p1y: number; p2x: number; p2y: number; duration_ms: number } };

export type HoverMotion = "swing";

export type BindTarget =
  | { Setting: { plugin_id: string; key: string } }
  | { Local: { surface_id: string; key: string } };

export interface TabItemSpec {
  id: string;
  label: string;
  badge?: string | null;
}

export interface IntrinsicSize {
  width?: number | null;
  height?: number | null;
  min_height?: number | null;
}

export type ColorValue =
  | { Rgba: [number, number, number, number] }
  | { Token: ColorToken };

export interface Edges {
  top: number;
  right: number;
  bottom: number;
  left: number;
}

export interface StyleProps {
  direction?: FlexDir;
  gap?: number;
  padding?: Edges;
  margin?: Edges;
  width?: number;
  height?: number;
  radius?: number;
  bg?: ColorValue;
  fg?: ColorValue;
  border_width?: number;
  border_color?: ColorValue;
  opacity?: number;
  font_size?: number;
  font_weight?: number;
  monospace?: boolean;
  flex_grow?: number;
  flex_shrink?: number;
  flex_wrap?: boolean;
  align_items?: string;
  justify_content?: string;
  min_width?: number;
  min_height?: number;
  max_width?: number;
  max_height?: number;
  overflow?: string;
  cursor?: string;
  show_on_hover?: boolean;
  hover?: StyleProps;
  focus?: StyleProps;
  motion?: MotionPreset;
  hide_below?: number;
  hover_motion?: HoverMotion;
}

export interface ClockSpec {
  from_ms: number;
  to_ms: number | null;
  at_ms: number;
  rate: number;
  running: boolean;
}

export type WidgetType =
  | "Box"
  | "Row"
  | "Column"
  | "ScrollView"
  | "Spacer"
  | "Divider"
  | { Text: string }
  | { Icon: string }
  | { Image: { url: string; width?: number | null; height?: number | null } }
  | { Button: { label: string; variant: string; disabled: boolean } }
  | { Toggle: boolean }
  | { Input: { value: string; placeholder: string; password: boolean } }
  | { Select: { selected: string; options: [string, string][] } }
  | { Slider: { value: number; min: number; max: number; step: number } }
  | { Badge: string }
  | { Tooltip: string }
  | { CodeBlock: { language: string; code: string } }
  | { Checkbox: { checked: boolean; label?: string | null; disabled?: boolean } }
  | { Radio: { selected: boolean; value: string; label?: string | null; disabled?: boolean } }
  | { Progress: { value?: number | null; indeterminate?: boolean; label?: string | null } }
  | { Spinner: { size?: number | null } }
  | { Tabs: { active: string; items: TabItemSpec[] } }
  | { Card: { title?: string | null; subtitle?: string | null; collapsible?: boolean; open?: boolean } }
  | { Markdown: string }
  | { Clock: ClockSpec }
  | { TimeBar: { clock: ClockSpec; length_ms: number } };

export interface UiNode {
  id: NodeId;
  widget_type: WidgetType;
  style: StyleProps;
  classes: string[];
  on_click: HandlerId | null;
  on_change: HandlerId | null;
  children: NodeId[];
  key?: string | null;
  tooltip?: string | null;
  bind?: BindTarget | null;
  disabled?: boolean;
}

export type UiOp =
  | { ReplaceTree: { root: NodeId | null; nodes: UiNode[] } }
  | { UpsertNode: UiNode }
  | { RemoveNode: NodeId }
  | { PatchStyle: { id: NodeId; style: StyleProps } }
  | { SetChildren: { id: NodeId; children: NodeId[] } };

export type UiEvent =
  | "Click"
  | { Toggle: boolean }
  | { Input: string }
  | { Select: string }
  | { Slider: number }
  | { Submit: string }
  | { TabChange: string }
  | { Radio: string }
  | "Dismiss";

export type ExprValue =
  | "Null"
  | { Bool: boolean }
  | { Int: number }
  | { Float: number }
  | { Str: string };

export type TemplateExpr =
  | { Const: ExprValue }
  | { Meta: string }
  | { Setting: string }
  | { StoreField: string }
  | { Eq: [TemplateExpr, TemplateExpr] }
  | { Gt: [TemplateExpr, TemplateExpr] }
  | { Gte: [TemplateExpr, TemplateExpr] }
  | { Lt: [TemplateExpr, TemplateExpr] }
  | { And: [TemplateExpr, TemplateExpr] }
  | { Or: [TemplateExpr, TemplateExpr] }
  | { Not: TemplateExpr }
  | { Add: [TemplateExpr, TemplateExpr] }
  | { Sub: [TemplateExpr, TemplateExpr] }
  | { Mul: [TemplateExpr, TemplateExpr] }
  | { Div: [TemplateExpr, TemplateExpr] }
  | { FormatDecimal: { value: TemplateExpr; precision: number; suffix: string } }
  | { Concat: TemplateExpr[] };

export interface TemplateChildSpec {
  widget_type: WidgetType;
  text_expr?: TemplateExpr | null;
  fg_expr?: TemplateExpr | null;
  bg_expr?: TemplateExpr | null;
  style?: StyleProps;
  classes?: string[];
}

export interface TemplateDef {
  plugin_id: string;
  slot_id: SlotId;
  when_expr: TemplateExpr | null;
  badge_text: TemplateExpr | null;
  fg_expr: TemplateExpr | null;
  bg_expr: TemplateExpr | null;
  classes: string[];
  style: StyleProps;
  on_click: HandlerId | null;
  children?: TemplateChildSpec[];
  intrinsic_size?: IntrinsicSize | null;
}

export type SettingOptionType =
  | "Boolean"
  | "String"
  | "Number"
  | "Integer"
  | "Select"
  | "Slider"
  | "Color"
  | "Component"
  | "Secret"
  | "Keybind"
  | "Button"
  | "Custom";

export interface PluginSettingDef {
  key: string;
  label: string;
  description: string;
  option_type: SettingOptionType;
  default_json: string;
  choices: { label: string; value: string }[];
  min: number | null;
  max: number | null;
  step: number | null;
  restart_needed: boolean;
}

export interface SlotCommitBatch {
  plugin_id: string;
  slot_id: SlotId;
  target_id: number;
  ops: UiOp[];
  intrinsic_size: IntrinsicSize;
  scroll_policy: ScrollPolicy;
}

export interface GatewayEvent {
  name: string;
  domain_id: number;
  payload_json: string;
  seq: number | null;
  synthetic: boolean;
}

export type GatewayInterceptOutcome =
  | "Pass"
  | { MutateJson: string }
  | "Drop";

export interface RestRequest {
  method: HttpMethod | Uppercase<HttpMethod>;
  path: string;
  headers: Record<string, string>;
  body: string | null;
}

export interface RestResponse {
  status: number;
  headers: Record<string, string>;
  body: string;
}

export type CommandOptionType =
  | "String"
  | "Integer"
  | "Boolean"
  | "User"
  | "Channel"
  | "Role"
  | "Number";

/** `name` is what people pick, `value` is what the command gets. */
export interface CommandChoice {
  name: string;
  value: string | number;
}

export interface CommandOption {
  name: string;
  description: string;
  option_type: CommandOptionType;
  required: boolean;
  /** Up to 25, for `String`, `Integer` and `Number`. Nothing else is accepted then. */
  choices?: CommandChoice[];
}

export interface CommandDef {
  plugin_id: string;
  name: string;
  description: string;
  options: CommandOption[];
}

export interface CommandInvocation {
  command_name: string;
  channel_id: number | string | null;
  guild_id: number | string | null;
  args_json: string;
}

export interface CommandResult {
  ok: boolean;
  reply_text: string | null;
  send_content: string | null;
}

type ShortcutModifiers = "ctrl" | "alt" | "ctrl-shift" | "ctrl-alt" | "alt-shift" | "ctrl-alt-shift";
type ShortcutLetter =
  | "a" | "b" | "c" | "d" | "e" | "f" | "g" | "h" | "i" | "j" | "k" | "l" | "m"
  | "n" | "o" | "p" | "q" | "r" | "s" | "t" | "u" | "v" | "w" | "x" | "y" | "z";
type ShortcutArrow = "up" | "down";
type ShortcutDigit = "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9";
type ShortcutFunctionKey = `f${"1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | `1${ShortcutDigit}` | "20" | "21" | "22" | "23" | "24"}`;

/** Keys that Sunrise, text fields and Windows need themselves are left out. */
export type Shortcut = Exclude<
  `${ShortcutModifiers}-${ShortcutLetter | ShortcutDigit | ShortcutArrow | ShortcutFunctionKey}`,
  | "ctrl-shift-s" | "ctrl-shift-i"
  | "ctrl-a" | "ctrl-c" | "ctrl-v" | "ctrl-x" | "ctrl-y" | "ctrl-z"
  | "alt-f4" | "alt-shift-f4"
>;

export interface KeybindDef {
  action_id: string;
  plugin_id: string;
  label: string;
  shortcut: Shortcut;
  handler_id: HandlerId;
}

export type ReplyTo = "older" | "newer";

export interface ReplyMove {
  to: ReplyTo;
  ping: boolean;
}

export type DeleteKey = "backspace" | "delete";

export interface UserRecord {
  id: number | string;
  username: string;
  discriminator: string;
  global_name: string | null;
  avatar: string | null;
  bot: boolean;
  public_flags: number;
}

export interface RoleRecord {
  id: number | string;
  guild_id: number | string;
  name: string;
  color: number;
  position: number;
  permissions: number | string;
  hoist: boolean;
}

export interface GuildRecord {
  id: number | string;
  name: string;
  icon: string | null;
  owner_id: number | string;
  member_count: number;
  features: string[];
  roles: Record<string, RoleRecord>;
  hydration: "Partial" | "Full";
}

export interface ChannelRecord {
  id: number | string;
  guild_id: number | string | null;
  channel_type: number;
  name: string | null;
  topic: string | null;
  position: number | null;
  parent_id: number | string | null;
  nsfw: boolean;
  last_message_id: number | string | null;
  recipient_ids: (number | string)[];
}

export interface MemberRecord {
  guild_id: number | string;
  user_id: number | string;
  nick: string | null;
  avatar: string | null;
  roles: (number | string)[];
  joined_at: string | null;
  communication_disabled_until: string | null;
}

export interface MessageEdit {
  edited_at: string;
  previous_content: string;
  new_content: string;
}

export interface MessageRecord {
  id: number | string;
  channel_id: number | string;
  guild_id: number | string | null;
  author_id: number | string;
  content: string;
  timestamp: string;
  edited_timestamp: string | null;
  message_type: number;
  referenced_message_id: number | string | null;
  attachments_json: string;
  embeds_json: string;
  deleted: boolean;
  received_at_ms: number | null;
}

export interface CurrentCall {
  channel_id: Snowflake;
  guild_id: Snowflake | null;
  since_ms: number;
}

export interface VoiceStateRecord {
  guild_id: number | string | null;
  channel_id: number | string | null;
  user_id: number | string;
  session_id: string;
  deaf: boolean;
  mute: boolean;
  self_deaf: boolean;
  self_mute: boolean;
  self_stream: boolean;
  self_video: boolean;
}

export interface ActivityRecord {
  name: string;
  activity_type: number;
  details: string | null;
  state: string | null;
  start_ms: number | null;
  end_ms: number | null;
}

export interface PresenceRecord {
  user_id: number | string;
  guild_id: number | string | null;
  status: string;
  desktop_status: string | null;
  mobile_status: string | null;
  web_status: string | null;
  embedded_status: string | null;
  vr_status: string | null;
  activities: ActivityRecord[];
}

export interface RelationshipRecord {
  id: number | string;
  relationship_type: number;
  nickname: string | null;
  user_id: number | string;
}

export interface ReadStateRecord {
  channel_id: number | string;
  last_message_id: number | string | null;
  mention_count: number;
}

export interface TypingRecord {
  channel_id: number | string;
  user_id: number | string;
  timestamp_ms: number;
}

export interface ShadowStoreStats {
  users: number;
  guilds: number;
  channels: number;
  members: number;
  messages: number;
  voice_states: number;
  presences: number;
  relationships: number;
  deleted_messages: number;
  edited_messages: number;
}

export interface RpcActivityInput {
  name: string;
  activity_type?: number;
  details?: string | null;
  state?: string | null;
  start_ms?: number | null;
  end_ms?: number | null;
  large_image_key?: string | null;
  large_image_text?: string | null;
  small_image_key?: string | null;
  small_image_text?: string | null;
  buttons?: { label: string; url: string }[];
}

export type ChatbarAnchor = "left-of-gift" | "right-of-emoji";
export type EndpointRuleAction = "drop" | "pass";
export type ModalSize = "sm" | "md" | "lg";

export interface ModalSpec {
  modal_id: string;
  plugin_id: string;
  title: string;
  subtitle?: string | null;
  size?: ModalSize;
  body_root: NodeId | null;
  body_nodes: UiNode[];
  footer_root?: NodeId | null;
  footer_nodes?: UiNode[];
  on_close?: HandlerId | null;
}

export interface ChatbarButtonSpec {
  button_id: string;
  plugin_id: string;
  anchor?: ChatbarAnchor;
  tooltip: string;
  icon_id: number;
  active_icon_id: number | null;
  svg_asset_path: string | null;
  active_svg_asset_path?: string | null;
  active: boolean;
  handler_id: HandlerId;
}

export interface TitleBarButtonSpec {
  button_id: string;
  plugin_id: string;
  tooltip: string;
  icon_id: number;
  active_icon_id: number | null;
  svg_asset_path: string | null;
  active_svg_asset_path?: string | null;
  active: boolean;
  danger: boolean;
  handler_id: HandlerId;
  outside_handler_id: HandlerId | null;
}

export interface EndpointRuleSpec {
  rule_id: string;
  plugin_id: string;
  method: string;
  path_pattern: string;
  action: EndpointRuleAction;
}

export interface ContextMenuItemSpec {
  item_id: string;
  plugin_id: string;
  label: string;
  danger: boolean;
  handler_id: HandlerId;
}

export interface PluginSettingsSectionSpec {
  section_id: string;
  plugin_id: string;
  title: string;
  description: string;
  root: NodeId | null;
  nodes: UiNode[];
}

export interface RawSunriseHost {
  pluginId: string;
  capabilities(): string[];
  log(level: string, message: string): void;
  gateway: {
    on(eventName: string, handler: (eventJson: string) => string | null | undefined): number;
    off(id: number): void;
    replay(eventName: string, payloadJson: string): void;
  };
  rest: {
    onRequest(handler: (reqJson: string) => string | boolean | null | undefined): number;
    onResponse(handler: (reqJson: string, respJson: string) => string | null | undefined): number;
    send(method: string, path: string, headersJson?: string, body?: string | null): Promise<string>;
  };
  fetch(url: string, optionsJson?: string): Promise<string>;
  store: RawPresences & {
    currentUserId(): string | null;
    getUser(id: string): string | null;
    getGuild(id: string): string | null;
    getChannel(id: string): string | null;
    getMember(guildId: string, userId: string): string | null;
    getMessage(id: string): string | null;
    getVoiceState(userId: string): string | null;
    currentCall(): string | null;
    getPresence(userId: string): string | null;
    getRelationships(): string;
    getRelationship?(userId: string): string | null;
    getUsers?(idsJson: string): string;
    getGuilds?(idsJson: string): string;
    findDmChannel?(userId: string): string | null;
    isMessageDeleted(id: string): boolean;
    getMessageEdits(id: string): string;
    getReadState(channelId: string): string | null;
    getTyping(channelId: string): string;
    stats(): string;
  };
  meta: {
    get(scope: string, id: string, key: string): string | null;
    set(scope: string, id: string, key: string, valueJson: string): void;
    remove(scope: string, id: string, key: string): void;
    snapshot(scope: string, id: string): string;
    clear(scope?: string): void;
  };
  slots: {
    mount(
      slotId: string,
      targetIdStr: string,
      nodesJson: string,
      intrinsicJson?: string,
      policy?: ScrollPolicy,
    ): void;
    mountTemplate(templateDefJson: string): void;
    commit(batchJson: string): void;
    unmount(slotId: string, targetId?: string): void;
    status(slotId: string): SlotStatus;
    onEvent(handlerId: number, handler: (eventJson: string) => void): void;
    offEvent?(handlerId: number): void;
  };
  gui?: RawDecorate & RawTitleBar & {
    prepend(ruleId: string, selector: string, nodesJson: string): void;
    append(ruleId: string, selector: string, nodesJson: string): void;
    insertBefore(ruleId: string, selector: string, name: string, nodesJson: string): void;
    replaceChildren(ruleId: string, selector: string, nodesJson: string): void;
    removeChildren(ruleId: string, selector: string): void;
    hide(ruleId: string, selector: string): void;
    patchStyle(ruleId: string, selector: string, styleJson: string): void;
    removeRule(ruleId: string): void;
    registerSvgAsset(assetPath: string, svgSource: string): void;
    addChatbarButton(buttonJson: string): void;
    removeChatbarButton(buttonId: string): void;
    addContextMenuItem(itemJson: string): void;
    registerSettingsSection(sectionJson: string): void;
    registerSettingsSchema?(defsJson: string): void;
    openModal?(modalJson: string): void;
    closeModal?(modalId?: string): void;
    clearAll(): void;
  };
  settings?: {
    registerSchema(defsJson: string): void;
  };
  net?: {
    setEndpointRule(ruleJson: string): void;
    removeEndpointRule(ruleId: string): void;
  };
  styles: {
    add(styleId: string, cssSource: string, layer?: StyleLayer): void;
    remove(styleId: string): void;
    setEnabled(styleId: string, enabled: boolean): void;
  };
  storage: {
    get(key: string): string | null;
    set(key: string, valueJson: string, ttlSecs?: number): void;
    delete(key: string): void;
    listKeys(prefix?: string): string;
    bytesUsed(): number;
  };
  secrets: {
    get(key: string): string | null;
    set(key: string, value: string): void;
    delete(key: string): void;
  };
  commands: {
    register(commandDefJson: string, handler: (invocationJson: string) => string): void;
    unregisterAll(): void;
  };
  keybinds: {
    register(keybindDefJson: string): void;
    unregisterAll(): void;
  };
  chat: {
    deleteOnClick(key: DeleteKey | null): void;
    moveReply(replyJson: string): void;
  };
  account: RawAccount;
  expressions: RawExpressions;
  media: RawMedia;
  messages: RawOutgoing & RawLoaded;
  timers: RawTimers;
  voice: RawVoice;
  rpc: {
    setActivity(activityJson: string): void;
    clearActivity(): void;
  };
  notices: {
    show(level: NoticeLevel, message: string, durationMs?: number): void;
  };
}

export function snowflakeTimestampMs(id: string | number | bigint | null | undefined): bigint | null {
  if (id === null || id === undefined) return null;
  const raw = String(id).trim();
  if (!/^\d+$/.test(raw)) return null;
  try {
    return (BigInt(raw) >> 22n) + DISCORD_EPOCH;
  } catch {
    return null;
  }
}

export function snowflakeDeltaMs(
  a: string | number | bigint | null | undefined,
  b: string | number | bigint | null | undefined,
): number | null {
  const ta = snowflakeTimestampMs(a);
  const tb = snowflakeTimestampMs(b);
  if (ta === null || tb === null) return null;
  return Number(tb - ta);
}

export function toSnowflake(id: string | number | bigint): Snowflake {
  return String(id);
}

export function toSafeU64Number(id: string | number | bigint): number {
  const n = Number(id);
  return Number.isFinite(n) ? Math.trunc(n) : 0;
}
