import { createAccount, type AccountClient } from "./api/account.ts";
import { createDecorate, type DecorateClient, type Decorator } from "./api/decorate.ts";
import { createLoaded, type LoadedClient } from "./api/loaded.ts";
import { createMedia, type MediaClient } from "./api/media.ts";
import { createOutgoing, type OutgoingClient } from "./api/outgoing.ts";
import { createPresences, type PresencesClient } from "./api/presences.ts";
import { createTimers, type TimersClient } from "./api/timers.ts";
import { createTitleBar, type TitleBarClient } from "./api/title-bar.ts";
import { createVoice, type VoiceClient } from "./api/voice.ts";
import type {
  ActivityRecord,
  ChannelRecord,
  ChatbarAnchor,
  ChatbarButtonSpec,
  CommandDef,
  CommandInvocation,
  CommandResult,
  ContextMenuItemSpec,
  EndpointRuleAction,
  EndpointRuleSpec,
  GatewayEvent,
  GatewayInterceptOutcome,
  GuildRecord,
  HandlerId,
  IntrinsicSize,
  KeybindDef,
  LogLevel,
  MemberRecord,
  MessageEdit,
  MessageRecord,
  ModalSize,
  ModalSpec,
  NoticeLevel,
  PluginSettingDef,
  PluginSettingsSectionSpec,
  PresenceRecord,
  RawSunriseHost,
  ReadStateRecord,
  RelationshipRecord,
  ReplyMove,
  ReplyTo,
  RestRequest,
  RestResponse,
  RpcActivityInput,
  ScrollPolicy,
  ShadowStoreStats,
  SlotId,
  SlotStatus,
  Snowflake,
  StyleLayer,
  TemplateChildSpec,
  TemplateDef,
  TemplateExpr,
  TypingRecord,
  UiEvent,
  UserRecord,
  VoiceStateRecord,
  CurrentCall,
} from "./types.ts";
import { toSnowflake } from "./types.ts";
import { allocateHandlerId, flattenTree, normalizeStyle, type VNode, type VNodeStyle } from "./ui.ts";

let hostOverride: RawSunriseHost | null = null;

export function setSunriseHost(host: RawSunriseHost | null): void {
  hostOverride = host;
}

export function getRawHost(): RawSunriseHost {
  if (hostOverride) return hostOverride;
  const g = globalThis as { __sunrise_host?: RawSunriseHost };
  if (!g.__sunrise_host) {
    throw new Error("sunrise host bridge is not initialized");
  }
  return g.__sunrise_host;
}

export function hasRawHost(): boolean {
  if (hostOverride) return true;
  const g = globalThis as { __sunrise_host?: RawSunriseHost };
  return Boolean(g.__sunrise_host);
}

function parseJsonOrNull<T>(raw: string | null | undefined): T | null {
  if (raw === null || raw === undefined || raw === "") return null;
  try {
    return JSON.parse(raw) as T;
  } catch {
    return null;
  }
}

export interface GatewayClient {
  on(
    eventName: string,
    handler: (payload: any, event: GatewayEvent) => GatewayInterceptOutcome | Record<string, any> | void | null,
  ): () => void;
  replay(eventName: string, payload: Record<string, any> | string): void;
}

export interface RestClient {
  onRequest(
    handler: (request: RestRequest) => RestRequest | false | "cancel" | void | null,
  ): () => void;
  onResponse(
    handler: (request: RestRequest, response: RestResponse) => RestResponse | void | null,
  ): () => void;
  send(
    method: string,
    path: string,
    options?: { headers?: Record<string, string>; body?: unknown },
  ): RestResponse;
  get(path: string, headers?: Record<string, string>): RestResponse;
  post(path: string, body?: unknown, headers?: Record<string, string>): RestResponse;
  put(path: string, body?: unknown, headers?: Record<string, string>): RestResponse;
  patch(path: string, body?: unknown, headers?: Record<string, string>): RestResponse;
  delete(path: string, headers?: Record<string, string>): RestResponse;
}

export interface StoreClient extends PresencesClient {
  currentUserId(): Snowflake | null;
  getUser(id: Snowflake | number): UserRecord | null;
  getGuild(id: Snowflake | number): GuildRecord | null;
  getChannel(id: Snowflake | number): ChannelRecord | null;
  getMember(guildId: Snowflake | number, userId: Snowflake | number): MemberRecord | null;
  getMessage(id: Snowflake | number): MessageRecord | null;
  getVoiceState(userId: Snowflake | number): VoiceStateRecord | null;
  currentCall(): CurrentCall | null;
  getPresence(userId: Snowflake | number): PresenceRecord | null;
  getRelationships(): RelationshipRecord[];
  isMessageDeleted(id: Snowflake | number): boolean;
  getMessageEdits(id: Snowflake | number): MessageEdit[];
  getReadState(channelId: Snowflake | number): ReadStateRecord | null;
  getTyping(channelId: Snowflake | number): TypingRecord[];
  stats(): ShadowStoreStats | null;
}

export interface MetaClient {
  get<T = unknown>(id: Snowflake | number, key: string, scope?: string): T | null;
  set(id: Snowflake | number, key: string, value: unknown, scope?: string): void;
  remove(id: Snowflake | number, key: string, scope?: string): void;
  snapshot(id: Snowflake | number, scope?: string): Record<string, unknown>;
  clear(scope?: string): void;
}

export interface MountTemplateInput {
  when?: TemplateExpr | null;
  badgeText?: TemplateExpr | null;
  fg?: TemplateExpr | null;
  bg?: TemplateExpr | null;
  classes?: string[];
  style?: VNodeStyle;
  onClick?: HandlerId | ((event: UiEvent) => void);
  children?: TemplateChildSpec[];
  intrinsicSize?: IntrinsicSize | null;
}

export interface SlotsClient {
  mount(
    slotId: SlotId,
    targetId: Snowflake | number,
    tree: VNode | null,
    opts?: { intrinsicSize?: IntrinsicSize; scrollPolicy?: ScrollPolicy },
  ): () => void;
  mountTemplate(slotId: SlotId, def: MountTemplateInput): () => void;
  unmount(slotId: SlotId, targetId?: Snowflake | number): void;
  status(slotId: SlotId): SlotStatus;
  onEvent(handlerId: HandlerId, handler: (event: UiEvent) => void): void;
}

export interface StylesClient {
  add(styleId: string, cssSource: string, layer?: StyleLayer): () => void;
  remove(styleId: string): void;
  setEnabled(styleId: string, enabled: boolean): void;
}

export interface StorageClient {
  get<T = unknown>(key: string): T | null;
  set(key: string, value: unknown, ttlSecs?: number): void;
  delete(key: string): void;
  listKeys(prefix?: string): string[];
  bytesUsed(): number;
}

export interface SecretsClient {
  get(key: string): string | null;
  set(key: string, value: string): void;
  delete(key: string): void;
}

export interface CommandsClient {
  register(
    def: Omit<CommandDef, "plugin_id"> & { plugin_id?: string },
    handler: (invocation: CommandInvocation, args: Record<string, any>) => CommandResult | string | void,
  ): () => void;
  unregisterAll(): void;
}

export interface KeybindsClient {
  /**
   * `onPress` runs instead of what Discord would do with the keys, wherever in Discord they are pressed.
   * If several plugins want the same shortcut, the one that registered it first has it.
   */
  register(def: Pick<KeybindDef, "action_id" | "label" | "shortcut">, onPress: () => void): () => void;
  unregisterAll(): void;
}

export interface ChatClient {
  moveReply(to: ReplyTo, options?: { ping?: boolean }): void;
}

export interface RpcClient {
  setActivity(activity: RpcActivityInput | ActivityRecord): void;
  clearActivity(): void;
}

export interface NoticesClient {
  show(level: NoticeLevel, message: string, durationMs?: number): void;
  info(message: string, durationMs?: number): void;
  success(message: string, durationMs?: number): void;
  warning(message: string, durationMs?: number): void;
  error(message: string, durationMs?: number): void;
}

export interface ChatbarButtonOptions {
  id: string;
  tooltip: string;
  anchor?: ChatbarAnchor;
  iconId?: number;
  activeIconId?: number | null;
  svgAssetPath?: string | null;
  activeSvgAssetPath?: string | null;
  active?: boolean;
  onClick?: HandlerId | ((event: UiEvent) => void);
}

export interface MountChatbarButtonOptions {
  id: string;
  anchor?: ChatbarAnchor;
  icon: string | number;
  activeIcon?: string | number | null;
  active?: boolean;
  tooltip: string;
  onClick?: HandlerId | ((event: UiEvent) => void);
}

export interface EndpointRuleOptions {
  id: string;
  method: string;
  pathPattern: string;
  action: EndpointRuleAction;
}

export interface NetClient {
  setEndpointRule(opts: EndpointRuleOptions): () => void;
  removeEndpointRule(ruleId: string): void;
}

export interface ContextMenuItemOptions {
  id: string;
  label: string;
  danger?: boolean;
  onClick?: HandlerId | ((event: UiEvent) => void);
}

export interface SettingsSectionOptions {
  id: string;
  title: string;
  description?: string;
  tree: VNode | null;
}

export interface OpenModalOptions {
  id: string;
  title: string;
  subtitle?: string;
  size?: ModalSize;
  body: VNode;
  footer?: VNode | null;
  onClose?: HandlerId | ((event: UiEvent) => void);
}

export interface GuiClient extends DecorateClient, TitleBarClient {
  prepend(selector: string, tree: VNode, ruleId?: string): () => void;
  append(selector: string, tree: VNode, ruleId?: string): () => void;
  replaceChildren(selector: string, tree: VNode, ruleId?: string): () => void;
  removeChildren(selector: string, ruleId?: string): () => void;
  hide(selector: string, ruleId?: string): () => void;
  patchStyle(selector: string, style: VNodeStyle, ruleId?: string): () => void;
  removeRule(ruleId: string): void;
  registerSvgAsset(assetPath: string, svgSource: string): void;
  registerSvgIcon(name: string, svgXml: string): string;
  addChatbarButton(opts: ChatbarButtonOptions): () => void;
  removeChatbarButton(buttonId: string): void;
  mountChatbarButton(opts: MountChatbarButtonOptions): () => void;
  updateChatbarButton(opts: Partial<MountChatbarButtonOptions> & { id: string }): void;
  unmountChatbarButton(buttonId: string): void;
  addContextMenuItem(opts: ContextMenuItemOptions): void;
  registerSettingsSection(opts: SettingsSectionOptions): void;
  registerSettingsSchema?(defs: PluginSettingDef[]): void;
  openModal(opts: OpenModalOptions): () => void;
  closeModal(modalId?: string): void;
  clearAll(): void;
}

export interface FetchOptions {
  method?: string;
  headers?: Record<string, string>;
  body?: string;
}

export interface FetchResponse {
  status: number;
  headers: Record<string, string>;
  body: string;
}

export interface SunriseClient {
  readonly pluginId: string;
  capabilities(): string[];
  log(level: LogLevel, message: string): void;
  fetch(url: string, options?: FetchOptions): Promise<FetchResponse>;
  account: AccountClient;
  gateway: GatewayClient;
  media: MediaClient;
  messages: OutgoingClient & LoadedClient;
  timers: TimersClient;
  voice: VoiceClient;
  rest: RestClient;
  net: NetClient;
  store: StoreClient;
  meta: MetaClient;
  slots: SlotsClient;
  gui: GuiClient;
  styles: StylesClient;
  storage: StorageClient;
  secrets: SecretsClient;
  commands: CommandsClient;
  keybinds: KeybindsClient;
  chat: ChatClient;
  rpc: RpcClient;
  notices: NoticesClient;
  registerSettingsSchema?(defs: PluginSettingDef[]): void;
  dispose(): void;
}

function normalizeOutcome(result: GatewayInterceptOutcome | Record<string, any> | void | null): string | null {
  if (result === null || result === undefined || result === "Pass") return null;
  if (result === "Drop") return JSON.stringify("Drop");
  if (typeof result === "object" && "MutateJson" in result) {
    return JSON.stringify(result);
  }
  return JSON.stringify({ MutateJson: JSON.stringify(result) });
}

export function createSunriseClient(pluginIdOverride?: string, defaultMetaScope?: string): SunriseClient {
  const resolveHost = () => getRawHost();
  const scopeOf = (scope?: string) => scope ?? defaultMetaScope ?? pluginIdOverride ?? resolveHost().pluginId;
  const pluginIdOf = () => pluginIdOverride ?? resolveHost().pluginId;
  const disposers = new Set<() => void>();
  const track = (dispose: () => void): (() => void) => {
    let disposed = false;
    const wrapped = () => {
      if (disposed) return;
      disposed = true;
      disposers.delete(wrapped);
      dispose();
    };
    disposers.add(wrapped);
    return wrapped;
  };
  const trackDecorator = (decorator: Decorator): Decorator => {
    const stop = track(() => decorator.stop());
    return {
      refresh: (id) => decorator.refresh(id),
      stop,
    };
  };
  const logDisposeError = (error: unknown) => {
    try {
      if (hasRawHost()) {
        resolveHost().log("error", `${pluginIdOf()}: resource disposal failed: ${error}`);
      }
    } catch {
      // Ignore logging errors during disposal so remaining disposers still run.
    }
  };

  const gateway: GatewayClient = {
    on(eventName, handler) {
      const host = resolveHost();
      const id = host.gateway.on(eventName, (eventJson) => {
        const event = parseJsonOrNull<GatewayEvent>(eventJson);
        if (!event) return null;
        const payload = parseJsonOrNull<Record<string, any>>(event.payload_json) ?? {};
        const outcome = handler(payload, event);
        return normalizeOutcome(outcome);
      });
      return track(() => host.gateway.off(id));
    },
    replay(eventName, payload) {
      const raw = typeof payload === "string" ? payload : JSON.stringify(payload);
      resolveHost().gateway.replay(eventName, raw);
    },
  };

  const rest: RestClient = {
    onRequest(handler) {
      const host = resolveHost();
      let active = true;
      host.rest.onRequest((reqJson) => {
        if (!active) return null;
        const req = parseJsonOrNull<RestRequest>(reqJson);
        if (!req) return null;
        const out = handler(req);
        if (out === false || out === "cancel") return false;
        if (!out) return null;
        return JSON.stringify(out);
      });
      return track(() => {
        active = false;
      });
    },
    onResponse(handler) {
      const host = resolveHost();
      let active = true;
      host.rest.onResponse((reqJson, respJson) => {
        if (!active) return null;
        const req = parseJsonOrNull<RestRequest>(reqJson);
        const resp = parseJsonOrNull<RestResponse>(respJson);
        if (!req || !resp) return null;
        const out = handler(req, resp);
        if (!out) return null;
        return JSON.stringify(out);
      });
      return track(() => {
        active = false;
      });
    },
    send(method, path, options) {
      const host = resolveHost();
      const headersJson = options?.headers ? JSON.stringify(options.headers) : undefined;
      const bodyStr =
        options?.body === undefined || options?.body === null
          ? null
          : typeof options.body === "string"
            ? options.body
            : JSON.stringify(options.body);
      const raw = host.rest.send(method, path, headersJson, bodyStr);
      return parseJsonOrNull<RestResponse>(raw) ?? { status: 0, headers: {}, body: "" };
    },
    get(path, headers) {
      return rest.send("GET", path, { headers });
    },
    post(path, body, headers) {
      return rest.send("POST", path, { headers, body });
    },
    put(path, body, headers) {
      return rest.send("PUT", path, { headers, body });
    },
    patch(path, body, headers) {
      return rest.send("PATCH", path, { headers, body });
    },
    delete(path, headers) {
      return rest.send("DELETE", path, { headers });
    },
  };

  const rawPresences = createPresences({
    raw: () => resolveHost().store,
    onEvent: (handlerId, handler) => slots.onEvent(handlerId, handler),
    after: (ms, run) => void resolveHost().timers.after(ms, run),
  });

  const store: StoreClient = {
    ...rawPresences,
    onPresences: (run) => track(rawPresences.onPresences(run)),
    currentUserId: () => resolveHost().store.currentUserId() ?? null,
    getUser: (id) => parseJsonOrNull<UserRecord>(resolveHost().store.getUser(toSnowflake(id))),
    getGuild: (id) => parseJsonOrNull<GuildRecord>(resolveHost().store.getGuild(toSnowflake(id))),
    getChannel: (id) => parseJsonOrNull<ChannelRecord>(resolveHost().store.getChannel(toSnowflake(id))),
    getMember: (guildId, userId) =>
      parseJsonOrNull<MemberRecord>(resolveHost().store.getMember(toSnowflake(guildId), toSnowflake(userId))),
    getMessage: (id) => parseJsonOrNull<MessageRecord>(resolveHost().store.getMessage(toSnowflake(id))),
    currentCall: () => parseJsonOrNull<CurrentCall>(resolveHost().store.currentCall()),
    getVoiceState: (userId) => parseJsonOrNull<VoiceStateRecord>(resolveHost().store.getVoiceState(toSnowflake(userId))),
    getPresence: (userId) => parseJsonOrNull<PresenceRecord>(resolveHost().store.getPresence(toSnowflake(userId))),
    getRelationships: () => parseJsonOrNull<RelationshipRecord[]>(resolveHost().store.getRelationships()) ?? [],
    isMessageDeleted: (id) => resolveHost().store.isMessageDeleted(toSnowflake(id)),
    getMessageEdits: (id) => parseJsonOrNull<MessageEdit[]>(resolveHost().store.getMessageEdits(toSnowflake(id))) ?? [],
    getReadState: (channelId) =>
      parseJsonOrNull<ReadStateRecord>(resolveHost().store.getReadState(toSnowflake(channelId))),
    getTyping: (channelId) => parseJsonOrNull<TypingRecord[]>(resolveHost().store.getTyping(toSnowflake(channelId))) ?? [],
    stats: () => parseJsonOrNull<ShadowStoreStats>(resolveHost().store.stats()),
  };

  const meta: MetaClient = {
    get: (id, key, scope) => parseJsonOrNull(resolveHost().meta.get(scopeOf(scope), toSnowflake(id), key)),
    set: (id, key, value, scope) =>
      resolveHost().meta.set(scopeOf(scope), toSnowflake(id), key, JSON.stringify(value)),
    remove: (id, key, scope) => resolveHost().meta.remove(scopeOf(scope), toSnowflake(id), key),
    snapshot: (id, scope) => {
      const texts = parseJsonOrNull<Record<string, string>>(resolveHost().meta.snapshot(scopeOf(scope), toSnowflake(id)));
      return Object.fromEntries(Object.entries(texts ?? {}).map(([key, text]) => [key, parseJsonOrNull(text)]));
    },
    clear: (scope) => resolveHost().meta.clear(scope ?? defaultMetaScope),
  };

  const slots: SlotsClient = {
    mount(slotId, targetId, tree, opts) {
      const host = resolveHost();
      const flat = flattenTree(tree);
      for (const [handlerId, callback] of flat.handlers.entries()) {
        host.slots.onEvent(handlerId, (eventJson) => {
          const event = parseJsonOrNull<UiEvent>(eventJson) ?? "Click";
          callback(event);
        });
      }
      const sf = toSnowflake(targetId);
      const intrinsicJson = opts?.intrinsicSize ? JSON.stringify(opts.intrinsicSize) : undefined;
      host.slots.mount(slotId, sf, JSON.stringify(flat.nodes), intrinsicJson, opts?.scrollPolicy ?? "Reserve");
      return track(() => host.slots.unmount(slotId, sf));
    },
    mountTemplate(slotId, def) {
      const host = resolveHost();
      let onClickId: HandlerId | null = null;
      if (typeof def.onClick === "number") {
        onClickId = def.onClick;
      } else if (typeof def.onClick === "function") {
        onClickId = allocateHandlerId();
        const cb = def.onClick;
        host.slots.onEvent(onClickId, (eventJson) => {
          cb(parseJsonOrNull<UiEvent>(eventJson) ?? "Click");
        });
      }
      const template: TemplateDef = {
        plugin_id: pluginIdOf(),
        slot_id: slotId,
        when_expr: def.when ?? null,
        badge_text: def.badgeText ?? null,
        fg_expr: def.fg ?? null,
        bg_expr: def.bg ?? null,
        classes: def.classes ?? [],
        style: normalizeStyle(def.style),
        on_click: onClickId,
        children: def.children ?? [],
        intrinsic_size: def.intrinsicSize ?? null,
      };
      host.slots.mountTemplate(JSON.stringify(template));
      return track(() => host.slots.unmount(slotId));
    },
    unmount: (slotId, targetId) =>
      resolveHost().slots.unmount(slotId, targetId !== undefined ? toSnowflake(targetId) : undefined),
    status: (slotId) => resolveHost().slots.status(slotId),
    onEvent(handlerId, handler) {
      resolveHost().slots.onEvent(handlerId, (eventJson) => {
        handler(parseJsonOrNull<UiEvent>(eventJson) ?? "Click");
      });
    },
  };

  let nextRuleSeq = 1;
  const makeRuleId = (prefix: string, provided?: string) => provided ?? `${pluginIdOf()}:${prefix}:${nextRuleSeq++}`;
  const bindTreeHandlers = (host: RawSunriseHost, tree: VNode | null, startId = 1) => {
    const flat = flattenTree(tree, startId);
    for (const [handlerId, callback] of flat.handlers.entries()) {
      host.slots.onEvent(handlerId, (eventJson) => {
        callback(parseJsonOrNull<UiEvent>(eventJson) ?? "Click");
      });
    }
    return flat;
  };
  const bindClick = (host: RawSunriseHost, onClick?: HandlerId | ((event: UiEvent) => void)): HandlerId => {
    if (typeof onClick === "number") return onClick;
    const id = allocateHandlerId();
    if (typeof onClick === "function") {
      host.slots.onEvent(id, (eventJson) => {
        onClick(parseJsonOrNull<UiEvent>(eventJson) ?? "Click");
      });
    }
    return id;
  };

  const mountedButtons = new Map<string, ChatbarButtonSpec>();
  const normalizeIconPath = (name: string): string => {
    const cleaned = name.trim().replace(/^\/+/, "").replace(/\/+$/, "");
    if (!cleaned || cleaned.includes("..") || cleaned.includes("\\")) {
      throw new Error(`invalid icon name: ${name}`);
    }
    if (cleaned.startsWith("sunrise/icons/")) {
      return cleaned.endsWith(".svg") ? cleaned : `${cleaned}.svg`;
    }
    const fileName = cleaned.endsWith(".svg") ? cleaned : `${cleaned}.svg`;
    return `sunrise/icons/${pluginIdOf()}/${fileName}`;
  };
  const applyIconRef = (
    icon: string | number | null | undefined,
    isActiveSlot: boolean,
    target: Pick<
      ChatbarButtonSpec,
      "icon_id" | "active_icon_id" | "svg_asset_path" | "active_svg_asset_path"
    >,
  ) => {
    if (icon === undefined) return;
    if (icon === null) {
      if (isActiveSlot) {
        target.active_icon_id = null;
        target.active_svg_asset_path = null;
      } else {
        target.icon_id = 0;
        target.svg_asset_path = null;
      }
      return;
    }
    if (typeof icon === "number") {
      if (isActiveSlot) {
        target.active_icon_id = icon;
        target.active_svg_asset_path = null;
      } else {
        target.icon_id = icon;
        target.svg_asset_path = null;
      }
      return;
    }
    const assetPath = icon.includes("/") ? icon : normalizeIconPath(icon);
    if (isActiveSlot) {
      target.active_icon_id = null;
      target.active_svg_asset_path = assetPath;
    } else {
      target.icon_id = 0;
      target.svg_asset_path = assetPath;
    }
  };

  const net: NetClient = {
    setEndpointRule(opts) {
      const host = resolveHost();
      const spec: EndpointRuleSpec = {
        rule_id: opts.id,
        plugin_id: pluginIdOf(),
        method: opts.method.toUpperCase(),
        path_pattern: opts.pathPattern,
        action: opts.action,
      };
      host.net?.setEndpointRule(JSON.stringify(spec));
      return track(() => host.net?.removeEndpointRule(opts.id));
    },
    removeEndpointRule(ruleId) {
      resolveHost().net?.removeEndpointRule(ruleId);
    },
  };

  const rawTitleBar = createTitleBar(() => resolveHost().gui, {
    pluginId: pluginIdOf,
    bindClick: (onClick) => bindClick(resolveHost(), onClick),
    setIcon: applyIconRef,
  });
  const rawDecorate = createDecorate({
    raw: () => resolveHost().gui!,
    onEvent: (handlerId, handler) => slots.onEvent(handlerId, handler),
    flatten: (tree) => bindTreeHandlers(resolveHost(), tree),
    logError: (message) => resolveHost().log("error", message),
  });

  const gui: GuiClient = {
    ...rawTitleBar,
    mountTitleBarButton: (opts) => track(rawTitleBar.mountTitleBarButton(opts)),
    ...rawDecorate,
    decorate: (prefix, draw, options) => trackDecorator(rawDecorate.decorate(prefix, draw, options)),
    replaceStatusDots: (draw) => trackDecorator(rawDecorate.replaceStatusDots(draw)),
    prepend(selector, tree, ruleId) {
      const host = resolveHost();
      const id = makeRuleId("prepend", ruleId);
      const flat = bindTreeHandlers(host, tree);
      host.gui?.prepend(id, selector, JSON.stringify(flat.nodes));
      return track(() => host.gui?.removeRule(id));
    },
    append(selector, tree, ruleId) {
      const host = resolveHost();
      const id = makeRuleId("append", ruleId);
      const flat = bindTreeHandlers(host, tree);
      host.gui?.append(id, selector, JSON.stringify(flat.nodes));
      return track(() => host.gui?.removeRule(id));
    },
    replaceChildren(selector, tree, ruleId) {
      const host = resolveHost();
      const id = makeRuleId("replace", ruleId);
      const flat = bindTreeHandlers(host, tree);
      host.gui?.replaceChildren(id, selector, JSON.stringify(flat.nodes));
      return track(() => host.gui?.removeRule(id));
    },
    removeChildren(selector, ruleId) {
      const host = resolveHost();
      const id = makeRuleId("clear", ruleId);
      host.gui?.removeChildren(id, selector);
      return track(() => host.gui?.removeRule(id));
    },
    hide(selector, ruleId) {
      const host = resolveHost();
      const id = makeRuleId("hide", ruleId);
      host.gui?.hide(id, selector);
      return track(() => host.gui?.removeRule(id));
    },
    patchStyle(selector, style, ruleId) {
      const host = resolveHost();
      const id = makeRuleId("style", ruleId);
      host.gui?.patchStyle(id, selector, JSON.stringify(normalizeStyle(style)));
      return track(() => host.gui?.removeRule(id));
    },
    removeRule(ruleId) {
      resolveHost().gui?.removeRule(ruleId);
    },
    registerSvgAsset(assetPath, svgSource) {
      resolveHost().gui?.registerSvgAsset(assetPath, svgSource);
    },
    registerSvgIcon(name, svgXml) {
      const assetPath = normalizeIconPath(name);
      resolveHost().gui?.registerSvgAsset(assetPath, svgXml);
      return assetPath;
    },
    addChatbarButton(opts) {
      const host = resolveHost();
      const handlerId = bindClick(host, opts.onClick);
      const spec: ChatbarButtonSpec = {
        button_id: opts.id,
        plugin_id: pluginIdOf(),
        anchor: opts.anchor ?? "left-of-gift",
        tooltip: opts.tooltip,
        icon_id: opts.iconId ?? 287,
        active_icon_id: opts.activeIconId ?? null,
        svg_asset_path: opts.svgAssetPath ?? null,
        active_svg_asset_path: opts.activeSvgAssetPath ?? null,
        active: Boolean(opts.active),
        handler_id: handlerId,
      };
      mountedButtons.set(opts.id, spec);
      host.gui?.addChatbarButton(JSON.stringify(spec));
      return track(() => {
        mountedButtons.delete(opts.id);
        host.gui?.removeChatbarButton(opts.id);
      });
    },
    removeChatbarButton(buttonId) {
      mountedButtons.delete(buttonId);
      resolveHost().gui?.removeChatbarButton(buttonId);
    },
    mountChatbarButton(opts) {
      const host = resolveHost();
      const handlerId = bindClick(host, opts.onClick);
      const spec: ChatbarButtonSpec = {
        button_id: opts.id,
        plugin_id: pluginIdOf(),
        anchor: opts.anchor ?? "left-of-gift",
        tooltip: opts.tooltip,
        icon_id: 0,
        active_icon_id: null,
        svg_asset_path: null,
        active_svg_asset_path: null,
        active: Boolean(opts.active),
        handler_id: handlerId,
      };
      applyIconRef(opts.icon, false, spec);
      applyIconRef(opts.activeIcon, true, spec);
      mountedButtons.set(opts.id, spec);
      host.gui?.addChatbarButton(JSON.stringify(spec));
      return track(() => {
        mountedButtons.delete(opts.id);
        host.gui?.removeChatbarButton(opts.id);
      });
    },
    updateChatbarButton(opts) {
      const host = resolveHost();
      const prev = mountedButtons.get(opts.id);
      const spec: ChatbarButtonSpec = prev
        ? { ...prev }
        : {
            button_id: opts.id,
            plugin_id: pluginIdOf(),
            anchor: opts.anchor ?? "left-of-gift",
            tooltip: opts.tooltip ?? "",
            icon_id: 0,
            active_icon_id: null,
            svg_asset_path: null,
            active_svg_asset_path: null,
            active: Boolean(opts.active),
            handler_id: bindClick(host, opts.onClick),
          };
      if (opts.anchor !== undefined) spec.anchor = opts.anchor;
      if (opts.tooltip !== undefined) spec.tooltip = opts.tooltip;
      if (opts.active !== undefined) spec.active = Boolean(opts.active);
      if (prev && opts.onClick !== undefined) {
        spec.handler_id = bindClick(host, opts.onClick);
      }
      applyIconRef(opts.icon, false, spec);
      applyIconRef(opts.activeIcon, true, spec);
      mountedButtons.set(opts.id, spec);
      host.gui?.addChatbarButton(JSON.stringify(spec));
    },
    unmountChatbarButton(buttonId) {
      mountedButtons.delete(buttonId);
      resolveHost().gui?.removeChatbarButton(buttonId);
    },
    addContextMenuItem(opts) {
      const host = resolveHost();
      const handlerId = bindClick(host, opts.onClick);
      const spec: ContextMenuItemSpec = {
        item_id: opts.id,
        plugin_id: pluginIdOf(),
        label: opts.label,
        danger: Boolean(opts.danger),
        handler_id: handlerId,
      };
      host.gui?.addContextMenuItem(JSON.stringify(spec));
    },
    registerSettingsSection(opts) {
      const host = resolveHost();
      const flat = bindTreeHandlers(host, opts.tree);
      const spec: PluginSettingsSectionSpec = {
        section_id: opts.id,
        plugin_id: pluginIdOf(),
        title: opts.title,
        description: opts.description ?? "",
        root: flat.root,
        nodes: flat.nodes,
      };
      host.gui?.registerSettingsSection(JSON.stringify(spec));
    },
    registerSettingsSchema(defs) {
      const host = resolveHost();
      const json = JSON.stringify(defs);
      if (host.settings?.registerSchema) {
        host.settings.registerSchema(json);
      } else {
        host.gui?.registerSettingsSchema?.(json);
      }
    },
    openModal(opts) {
      const host = resolveHost();
      const bodyFlat = bindTreeHandlers(host, opts.body, 1);
      const maxBodyId = bodyFlat.nodes.reduce((max, n) => (n.id > max ? n.id : max), 0);
      const footerFlat = opts.footer ? bindTreeHandlers(host, opts.footer, maxBodyId + 1) : null;
      const onCloseId = opts.onClose !== undefined ? bindClick(host, opts.onClose) : null;
      const spec: ModalSpec = {
        modal_id: opts.id,
        plugin_id: pluginIdOf(),
        title: opts.title,
        subtitle: opts.subtitle ?? null,
        size: opts.size ?? "md",
        body_root: bodyFlat.root,
        body_nodes: bodyFlat.nodes,
        footer_root: footerFlat ? footerFlat.root : null,
        footer_nodes: footerFlat ? footerFlat.nodes : [],
        on_close: onCloseId,
      };
      host.gui?.openModal?.(JSON.stringify(spec));
      return track(() => host.gui?.closeModal?.(opts.id));
    },
    closeModal(modalId) {
      resolveHost().gui?.closeModal?.(modalId);
    },
    clearAll() {
      resolveHost().gui?.clearAll();
    },
  };

  const styles: StylesClient = {
    add(styleId, cssSource, layer = 1) {
      const host = resolveHost();
      host.styles.add(styleId, cssSource, layer);
      return track(() => host.styles.remove(styleId));
    },
    remove: (styleId) => resolveHost().styles.remove(styleId),
    setEnabled: (styleId, enabled) => resolveHost().styles.setEnabled(styleId, enabled),
  };

  const storage: StorageClient = {
    get: (key) => parseJsonOrNull(resolveHost().storage.get(key)),
    set: (key, value, ttlSecs) => resolveHost().storage.set(key, JSON.stringify(value), ttlSecs),
    delete: (key) => resolveHost().storage.delete(key),
    listKeys: (prefix) => parseJsonOrNull<string[]>(resolveHost().storage.listKeys(prefix)) ?? [],
    bytesUsed: () => resolveHost().storage.bytesUsed(),
  };

  const secrets: SecretsClient = {
    get: (key) => resolveHost().secrets.get(key) ?? null,
    set: (key, value) => resolveHost().secrets.set(key, value),
    delete: (key) => resolveHost().secrets.delete(key),
  };

  const registeredCommands = new Map<string, { full: CommandDef; rawHandler: (invJson: string) => string }>();
  const commands: CommandsClient = {
    register(def, handler) {
      const host = resolveHost();
      const full: CommandDef = {
        plugin_id: def.plugin_id ?? pluginIdOf(),
        name: def.name,
        description: def.description,
        options: def.options,
      };
      const rawHandler = (invJson: string) => {
        const inv = parseJsonOrNull<CommandInvocation>(invJson);
        if (!inv) {
          return JSON.stringify({ ok: false, reply_text: "invalid invocation", send_content: null });
        }
        const args = parseJsonOrNull<Record<string, any>>(inv.args_json) ?? {};
        const out = handler(inv, args);
        if (!out) {
          return JSON.stringify({ ok: true, reply_text: null, send_content: null });
        }
        if (typeof out === "string") {
          return JSON.stringify({ ok: true, reply_text: out, send_content: null });
        }
        return JSON.stringify(out);
      };
      const entry = { full, rawHandler };
      host.commands.register(JSON.stringify(full), rawHandler);
      registeredCommands.set(full.name, entry);
      return track(() => {
        if (registeredCommands.get(full.name) !== entry) return;
        registeredCommands.delete(full.name);
        host.commands.unregisterAll();
        for (const other of registeredCommands.values()) {
          host.commands.register(JSON.stringify(other.full), other.rawHandler);
        }
      });
    },
    unregisterAll() {
      registeredCommands.clear();
      resolveHost().commands.unregisterAll();
    },
  };

  const registeredKeybinds = new Map<string, KeybindDef>();
  const keybinds: KeybindsClient = {
    register(def, onPress) {
      const host = resolveHost();
      const full: KeybindDef = {
        action_id: def.action_id,
        plugin_id: pluginIdOf(),
        label: def.label,
        shortcut: def.shortcut,
        handler_id: bindClick(host, () => onPress()),
      };
      host.keybinds.register(JSON.stringify(full));
      registeredKeybinds.set(full.action_id, full);
      return track(() => {
        if (registeredKeybinds.get(full.action_id) !== full) return;
        registeredKeybinds.delete(full.action_id);
        host.keybinds.unregisterAll();
        for (const other of registeredKeybinds.values()) host.keybinds.register(JSON.stringify(other));
      });
    },
    unregisterAll() {
      registeredKeybinds.clear();
      resolveHost().keybinds.unregisterAll();
    },
  };

  const chat: ChatClient = {
    moveReply(to, options) {
      const reply: ReplyMove = { to, ping: options?.ping ?? true };
      resolveHost().chat.moveReply(JSON.stringify(reply));
    },
  };

  const rpc: RpcClient = {
    setActivity: (activity) => resolveHost().rpc.setActivity(JSON.stringify(activity)),
    clearActivity: () => resolveHost().rpc.clearActivity(),
  };

  const notices: NoticesClient = {
    show: (level, message, durationMs = 4000) => resolveHost().notices.show(level, message, durationMs),
    info: (message, durationMs) => resolveHost().notices.show("Info", message, durationMs),
    success: (message, durationMs) => resolveHost().notices.show("Success", message, durationMs),
    warning: (message, durationMs) => resolveHost().notices.show("Warning", message, durationMs),
    error: (message, durationMs) => resolveHost().notices.show("Error", message, durationMs),
  };

  const rawAccount = createAccount(() => resolveHost().account, (run) => bindClick(resolveHost(), run));
  const account: AccountClient = {
    ...rawAccount,
    onShowActivityChange: (listener) => track(rawAccount.onShowActivityChange(listener)),
  };

  const rawMedia = createMedia(() => resolveHost().media);
  const media: MediaClient = {
    ...rawMedia,
    onChange: (app, run) => track(rawMedia.onChange(app, run)),
  };

  const rawOutgoing = createOutgoing(() => resolveHost().messages);
  const rawLoaded = createLoaded(() => resolveHost().messages);
  const messages: OutgoingClient & LoadedClient = {
    ...rawOutgoing,
    onSend: (handler) => track(rawOutgoing.onSend(handler)),
    ...rawLoaded,
    onLoaded: (handler) => track(rawLoaded.onLoaded(handler)),
  };

  const rawTimers = createTimers(() => resolveHost().timers);
  const timers: TimersClient = {
    every: (ms, run) => track(rawTimers.every(ms, run)),
    after: (ms, run) => track(rawTimers.after(ms, run)),
  };

  const rawVoice = createVoice(() => resolveHost().voice);
  const voice: VoiceClient = {
    ...rawVoice,
    raiseLimit: (options) => track(rawVoice.raiseLimit(options)),
  };

  const dispose = () => {
    const pending = Array.from(disposers).reverse();
    disposers.clear();
    for (const fn of pending) {
      try {
        fn();
      } catch (error) {
        logDisposeError(error);
      }
    }
    mountedButtons.clear();
    registeredCommands.clear();
    registeredKeybinds.clear();
  };

  return {
    get pluginId() {
      return pluginIdOf();
    },
    capabilities: () => resolveHost().capabilities(),
    log: (level, message) => resolveHost().log(level, message),
    fetch: async (url, options) =>
      JSON.parse(await resolveHost().fetch(url, options ? JSON.stringify(options) : undefined)) as FetchResponse,
    gateway,
    rest,
    net,
    store,
    meta,
    slots,
    gui,
    styles,
    storage,
    secrets,
    commands,
    keybinds,
    chat,
    account,
    media,
    messages,
    timers,
    voice,
    rpc,
    notices,
    registerSettingsSchema(defs) {
      const host = resolveHost();
      const json = JSON.stringify(defs);
      if (host.settings?.registerSchema) {
        host.settings.registerSchema(json);
      } else {
        host.gui?.registerSettingsSchema?.(json);
      }
    },
    dispose,
  };
}
