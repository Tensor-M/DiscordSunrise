import { createAccount, type AccountClient } from "./api/account.ts";
import { createDecorate, type DecorateClient } from "./api/decorate.ts";
import { createLoaded, type LoadedClient } from "./api/loaded.ts";
import { createMedia, type MediaClient } from "./api/media.ts";
import { createOutgoing, type OutgoingClient } from "./api/outgoing.ts";
import { createPresences, type PresencesClient } from "./api/presences.ts";
import { createTimers, type TimersClient } from "./api/timers.ts";
import { createTitleBar, type TitleBarClient } from "./api/title-bar.ts";
import { createVoice, type VoiceClient } from "./api/voice.ts";
import { createLifecycle } from "./lifecycle.ts";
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
  onEvent(handlerId: HandlerId, handler: (event: UiEvent) => void): () => void;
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
      return () => host.gateway.off(id);
    },
    replay(eventName, payload) {
      const raw = typeof payload === "string" ? payload : JSON.stringify(payload);
      resolveHost().gateway.replay(eventName, raw);
    },
  };

  let fallbackReqHost: RawSunriseHost | null = null;
  let nextFallbackReqId = 1;
  const fallbackReqHandlers = new Map<number, (reqJson: string) => string | boolean | null | undefined>();

  let fallbackRespHost: RawSunriseHost | null = null;
  let nextFallbackRespId = 1;
  const fallbackRespHandlers = new Map<
    number,
    (reqJson: string, respJson: string) => string | null | undefined
  >();

  const rest: RestClient = {
    onRequest(handler) {
      const host = resolveHost();
      const invoke = (reqJson: string): string | boolean | null => {
        const req = parseJsonOrNull<RestRequest>(reqJson);
        if (!req) return null;
        const out = handler(req);
        if (out === false || out === "cancel") return false;
        if (!out) return null;
        return JSON.stringify(out);
      };
      if (host.rest.offRequest) {
        let id: number | null = null;
        const life = createLifecycle(() => {
          if (id !== null) host.rest.offRequest?.(id);
        });
        id = host.rest.onRequest(life.guard(invoke, null));
        return life.dispose;
      }
      if (fallbackReqHost !== host) {
        fallbackReqHandlers.clear();
        host.rest.onRequest((reqJson) => {
          let currentJson = reqJson;
          let mutated = false;
          for (const fn of [...fallbackReqHandlers.values()]) {
            const res = fn(currentJson);
            if (res === false) return false;
            if (typeof res === "string") {
              currentJson = res;
              mutated = true;
            }
          }
          return mutated ? currentJson : null;
        });
        fallbackReqHost = host;
      }
      const id = nextFallbackReqId++;
      const life = createLifecycle(() => {
        fallbackReqHandlers.delete(id);
      });
      fallbackReqHandlers.set(id, life.guard(invoke, null));
      return life.dispose;
    },
    onResponse(handler) {
      const host = resolveHost();
      const invoke = (reqJson: string, respJson: string): string | null => {
        const req = parseJsonOrNull<RestRequest>(reqJson);
        const resp = parseJsonOrNull<RestResponse>(respJson);
        if (!req || !resp) return null;
        const out = handler(req, resp);
        if (!out) return null;
        return JSON.stringify(out);
      };
      if (host.rest.offResponse) {
        let id: number | null = null;
        const life = createLifecycle(() => {
          if (id !== null) host.rest.offResponse?.(id);
        });
        id = host.rest.onResponse(life.guard(invoke, null));
        return life.dispose;
      }
      if (fallbackRespHost !== host) {
        fallbackRespHandlers.clear();
        host.rest.onResponse((reqJson, respJson) => {
          let currentRespJson = respJson;
          let mutated = false;
          for (const fn of [...fallbackRespHandlers.values()]) {
            const res = fn(reqJson, currentRespJson);
            if (typeof res === "string") {
              currentRespJson = res;
              mutated = true;
            }
          }
          return mutated ? currentRespJson : null;
        });
        fallbackRespHost = host;
      }
      const id = nextFallbackRespId++;
      const life = createLifecycle(() => {
        fallbackRespHandlers.delete(id);
      });
      fallbackRespHandlers.set(id, life.guard(invoke, null));
      return life.dispose;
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

  const store: StoreClient = {
    ...createPresences({
      raw: () => resolveHost().store,
      onEvent: (handlerId, handler) => slots.onEvent(handlerId, handler),
      after: (ms, run) => {
        const host = resolveHost();
        const id = host.timers.after(ms, run);
        return () => host.timers.clear(id);
      },
    }),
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

  const slotEventDisposers = new Map<HandlerId, () => void>();
  const registerSlotEvent = (
    host: RawSunriseHost,
    handlerId: HandlerId,
    handler: (event: UiEvent) => void,
  ): (() => void) => {
    slotEventDisposers.get(handlerId)?.();
    const life = createLifecycle(() => {
      if (slotEventDisposers.get(handlerId) === life.dispose) {
        slotEventDisposers.delete(handlerId);
      }
      host.slots.offEvent?.(handlerId);
    });
    slotEventDisposers.set(handlerId, life.dispose);
    host.slots.onEvent(
      handlerId,
      life.guard((eventJson) => {
        handler(parseJsonOrNull<UiEvent>(eventJson) ?? "Click");
      }),
    );
    return life.dispose;
  };
  const disposeSlotEvent = (handlerId: HandlerId | null | undefined) => {
    if (handlerId === null || handlerId === undefined) return;
    slotEventDisposers.get(handlerId)?.();
  };

  const mountedTargetDisposers = new Map<string, () => void>();
  const mountedTemplateDisposers = new Map<SlotId, Set<() => void>>();

  const slots: SlotsClient = {
    mount(slotId, targetId, tree, opts) {
      const host = resolveHost();
      const sf = toSnowflake(targetId);
      const key = `${slotId}:${sf}`;
      mountedTargetDisposers.get(key)?.();
      const flat = flattenTree(tree);
      const offHandlers: (() => void)[] = [];
      for (const [handlerId, callback] of flat.handlers.entries()) {
        offHandlers.push(registerSlotEvent(host, handlerId, callback));
      }
      const disposeHandlers = () => {
        for (const off of offHandlers) off();
      };
      const intrinsicJson = opts?.intrinsicSize ? JSON.stringify(opts.intrinsicSize) : undefined;
      try {
        host.slots.mount(slotId, sf, JSON.stringify(flat.nodes), intrinsicJson, opts?.scrollPolicy ?? "Reserve");
      } catch (error) {
        disposeHandlers();
        throw error;
      }
      const life = createLifecycle(() => {
        if (mountedTargetDisposers.get(key) === disposeHandlers) {
          mountedTargetDisposers.delete(key);
        }
        disposeHandlers();
        host.slots.unmount(slotId, sf);
      });
      mountedTargetDisposers.set(key, disposeHandlers);
      return life.dispose;
    },
    mountTemplate(slotId, def) {
      const host = resolveHost();
      let onClickId: HandlerId | null = null;
      let offClick: (() => void) | null = null;
      if (typeof def.onClick === "number") {
        onClickId = def.onClick;
      } else if (typeof def.onClick === "function") {
        onClickId = allocateHandlerId();
        offClick = registerSlotEvent(host, onClickId, def.onClick);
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
      try {
        host.slots.mountTemplate(JSON.stringify(template));
      } catch (error) {
        offClick?.();
        throw error;
      }
      const disposeClick = () => offClick?.();
      let slotSet = mountedTemplateDisposers.get(slotId);
      if (!slotSet) {
        slotSet = new Set();
        mountedTemplateDisposers.set(slotId, slotSet);
      }
      slotSet.add(disposeClick);
      const life = createLifecycle(() => {
        disposeClick();
        slotSet?.delete(disposeClick);
        if (slotSet && slotSet.size === 0) mountedTemplateDisposers.delete(slotId);
        host.slots.unmount(slotId);
      });
      return life.dispose;
    },
    unmount(slotId, targetId) {
      const sf = targetId !== undefined ? toSnowflake(targetId) : undefined;
      if (sf !== undefined) {
        const key = `${slotId}:${sf}`;
        mountedTargetDisposers.get(key)?.();
        mountedTargetDisposers.delete(key);
      } else {
        const prefix = `${slotId}:`;
        for (const [key, dispose] of [...mountedTargetDisposers.entries()]) {
          if (key.startsWith(prefix)) {
            dispose();
            mountedTargetDisposers.delete(key);
          }
        }
        const templateSet = mountedTemplateDisposers.get(slotId);
        if (templateSet) {
          for (const dispose of [...templateSet]) dispose();
          mountedTemplateDisposers.delete(slotId);
        }
      }
      resolveHost().slots.unmount(slotId, sf);
    },
    status: (slotId) => resolveHost().slots.status(slotId),
    onEvent(handlerId, handler) {
      return registerSlotEvent(resolveHost(), handlerId, handler);
    },
  };

  let nextRuleSeq = 1;
  const makeRuleId = (prefix: string, provided?: string) => provided ?? `${pluginIdOf()}:${prefix}:${nextRuleSeq++}`;
  const bindTreeHandlers = (host: RawSunriseHost, tree: VNode | null, startId = 1) => {
    const flat = flattenTree(tree, startId);
    const disposers: (() => void)[] = [];
    for (const [handlerId, callback] of flat.handlers.entries()) {
      disposers.push(registerSlotEvent(host, handlerId, callback));
    }
    const dispose = () => {
      for (const off of disposers) off();
    };
    return { ...flat, dispose };
  };
  const bindClick = (
    host: RawSunriseHost,
    onClick?: HandlerId | ((event: UiEvent) => void),
  ): { id: HandlerId; dispose: () => void } => {
    if (typeof onClick === "number") return { id: onClick, dispose: () => {} };
    const id = allocateHandlerId();
    if (typeof onClick === "function") {
      const dispose = registerSlotEvent(host, id, onClick);
      return { id, dispose };
    }
    return { id, dispose: () => {} };
  };

  const guiRuleDisposers = new Map<string, () => void>();
  const chatbarButtonDisposers = new Map<string, () => void>();
  const contextMenuDisposers = new Map<string, () => void>();
  const settingsSectionDisposers = new Map<string, () => void>();
  const modalDisposers = new Map<string, () => void>();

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
      return () => host.net?.removeEndpointRule(opts.id);
    },
    removeEndpointRule(ruleId) {
      resolveHost().net?.removeEndpointRule(ruleId);
    },
  };

  const gui: GuiClient = {
    ...createTitleBar(() => resolveHost().gui, {
      pluginId: pluginIdOf,
      bindClick: (onClick) => bindClick(resolveHost(), onClick).id,
      unbindClick: disposeSlotEvent,
      setIcon: applyIconRef,
    }),
    ...createDecorate({
      raw: () => resolveHost().gui!,
      onEvent: (handlerId, handler) => slots.onEvent(handlerId, handler),
      flatten: (tree) => bindTreeHandlers(resolveHost(), tree),
      logError: (message) => resolveHost().log("error", message),
    }),
    prepend(selector, tree, ruleId) {
      const host = resolveHost();
      const id = makeRuleId("prepend", ruleId);
      guiRuleDisposers.get(id)?.();
      const flat = bindTreeHandlers(host, tree);
      try {
        host.gui?.prepend(id, selector, JSON.stringify(flat.nodes));
      } catch (error) {
        flat.dispose();
        throw error;
      }
      guiRuleDisposers.set(id, flat.dispose);
      const life = createLifecycle(() => {
        if (guiRuleDisposers.get(id) === flat.dispose) guiRuleDisposers.delete(id);
        flat.dispose();
        host.gui?.removeRule(id);
      });
      return life.dispose;
    },
    append(selector, tree, ruleId) {
      const host = resolveHost();
      const id = makeRuleId("append", ruleId);
      guiRuleDisposers.get(id)?.();
      const flat = bindTreeHandlers(host, tree);
      try {
        host.gui?.append(id, selector, JSON.stringify(flat.nodes));
      } catch (error) {
        flat.dispose();
        throw error;
      }
      guiRuleDisposers.set(id, flat.dispose);
      const life = createLifecycle(() => {
        if (guiRuleDisposers.get(id) === flat.dispose) guiRuleDisposers.delete(id);
        flat.dispose();
        host.gui?.removeRule(id);
      });
      return life.dispose;
    },
    replaceChildren(selector, tree, ruleId) {
      const host = resolveHost();
      const id = makeRuleId("replace", ruleId);
      guiRuleDisposers.get(id)?.();
      const flat = bindTreeHandlers(host, tree);
      try {
        host.gui?.replaceChildren(id, selector, JSON.stringify(flat.nodes));
      } catch (error) {
        flat.dispose();
        throw error;
      }
      guiRuleDisposers.set(id, flat.dispose);
      const life = createLifecycle(() => {
        if (guiRuleDisposers.get(id) === flat.dispose) guiRuleDisposers.delete(id);
        flat.dispose();
        host.gui?.removeRule(id);
      });
      return life.dispose;
    },
    removeChildren(selector, ruleId) {
      const host = resolveHost();
      const id = makeRuleId("clear", ruleId);
      guiRuleDisposers.get(id)?.();
      guiRuleDisposers.delete(id);
      host.gui?.removeChildren(id, selector);
      return () => host.gui?.removeRule(id);
    },
    hide(selector, ruleId) {
      const host = resolveHost();
      const id = makeRuleId("hide", ruleId);
      guiRuleDisposers.get(id)?.();
      guiRuleDisposers.delete(id);
      host.gui?.hide(id, selector);
      return () => host.gui?.removeRule(id);
    },
    patchStyle(selector, style, ruleId) {
      const host = resolveHost();
      const id = makeRuleId("style", ruleId);
      guiRuleDisposers.get(id)?.();
      guiRuleDisposers.delete(id);
      host.gui?.patchStyle(id, selector, JSON.stringify(normalizeStyle(style)));
      return () => host.gui?.removeRule(id);
    },
    removeRule(ruleId) {
      guiRuleDisposers.get(ruleId)?.();
      guiRuleDisposers.delete(ruleId);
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
      chatbarButtonDisposers.get(opts.id)?.();
      const click = bindClick(host, opts.onClick);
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
        handler_id: click.id,
      };
      try {
        host.gui?.addChatbarButton(JSON.stringify(spec));
      } catch (error) {
        click.dispose();
        throw error;
      }
      mountedButtons.set(opts.id, spec);
      chatbarButtonDisposers.set(opts.id, click.dispose);
      const life = createLifecycle(() => {
        if (chatbarButtonDisposers.get(opts.id) === click.dispose) chatbarButtonDisposers.delete(opts.id);
        click.dispose();
        mountedButtons.delete(opts.id);
        host.gui?.removeChatbarButton(opts.id);
      });
      return life.dispose;
    },
    removeChatbarButton(buttonId) {
      chatbarButtonDisposers.get(buttonId)?.();
      chatbarButtonDisposers.delete(buttonId);
      mountedButtons.delete(buttonId);
      resolveHost().gui?.removeChatbarButton(buttonId);
    },
    mountChatbarButton(opts) {
      const host = resolveHost();
      chatbarButtonDisposers.get(opts.id)?.();
      const click = bindClick(host, opts.onClick);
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
        handler_id: click.id,
      };
      applyIconRef(opts.icon, false, spec);
      applyIconRef(opts.activeIcon, true, spec);
      try {
        host.gui?.addChatbarButton(JSON.stringify(spec));
      } catch (error) {
        click.dispose();
        throw error;
      }
      mountedButtons.set(opts.id, spec);
      chatbarButtonDisposers.set(opts.id, click.dispose);
      const life = createLifecycle(() => {
        if (chatbarButtonDisposers.get(opts.id) === click.dispose) chatbarButtonDisposers.delete(opts.id);
        click.dispose();
        mountedButtons.delete(opts.id);
        host.gui?.removeChatbarButton(opts.id);
      });
      return life.dispose;
    },
    updateChatbarButton(opts) {
      const host = resolveHost();
      const prev = mountedButtons.get(opts.id);
      let newClick: { id: HandlerId; dispose: () => void } | null = null;
      const spec: ChatbarButtonSpec = prev
        ? { ...prev }
        : (() => {
            newClick = bindClick(host, opts.onClick);
            return {
              button_id: opts.id,
              plugin_id: pluginIdOf(),
              anchor: opts.anchor ?? "left-of-gift",
              tooltip: opts.tooltip ?? "",
              icon_id: 0,
              active_icon_id: null,
              svg_asset_path: null,
              active_svg_asset_path: null,
              active: Boolean(opts.active),
              handler_id: newClick.id,
            };
          })();
      if (opts.anchor !== undefined) spec.anchor = opts.anchor;
      if (opts.tooltip !== undefined) spec.tooltip = opts.tooltip;
      if (opts.active !== undefined) spec.active = Boolean(opts.active);
      if (prev && opts.onClick !== undefined) {
        chatbarButtonDisposers.get(opts.id)?.();
        newClick = bindClick(host, opts.onClick);
        spec.handler_id = newClick.id;
      }
      applyIconRef(opts.icon, false, spec);
      applyIconRef(opts.activeIcon, true, spec);
      mountedButtons.set(opts.id, spec);
      if (newClick) chatbarButtonDisposers.set(opts.id, newClick.dispose);
      host.gui?.addChatbarButton(JSON.stringify(spec));
    },
    unmountChatbarButton(buttonId) {
      chatbarButtonDisposers.get(buttonId)?.();
      chatbarButtonDisposers.delete(buttonId);
      mountedButtons.delete(buttonId);
      resolveHost().gui?.removeChatbarButton(buttonId);
    },
    addContextMenuItem(opts) {
      const host = resolveHost();
      contextMenuDisposers.get(opts.id)?.();
      const click = bindClick(host, opts.onClick);
      const spec: ContextMenuItemSpec = {
        item_id: opts.id,
        plugin_id: pluginIdOf(),
        label: opts.label,
        danger: Boolean(opts.danger),
        handler_id: click.id,
      };
      try {
        host.gui?.addContextMenuItem(JSON.stringify(spec));
      } catch (error) {
        click.dispose();
        throw error;
      }
      contextMenuDisposers.set(opts.id, click.dispose);
    },
    registerSettingsSection(opts) {
      const host = resolveHost();
      settingsSectionDisposers.get(opts.id)?.();
      const flat = bindTreeHandlers(host, opts.tree);
      const spec: PluginSettingsSectionSpec = {
        section_id: opts.id,
        plugin_id: pluginIdOf(),
        title: opts.title,
        description: opts.description ?? "",
        root: flat.root,
        nodes: flat.nodes,
      };
      try {
        host.gui?.registerSettingsSection(JSON.stringify(spec));
      } catch (error) {
        flat.dispose();
        throw error;
      }
      settingsSectionDisposers.set(opts.id, flat.dispose);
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
      modalDisposers.get(opts.id)?.();
      const bodyFlat = bindTreeHandlers(host, opts.body, 1);
      const maxBodyId = bodyFlat.nodes.reduce((max, n) => (n.id > max ? n.id : max), 0);
      const footerFlat = opts.footer ? bindTreeHandlers(host, opts.footer, maxBodyId + 1) : null;
      const onClose = opts.onClose !== undefined ? bindClick(host, opts.onClose) : null;
      const disposeHandlers = () => {
        bodyFlat.dispose();
        footerFlat?.dispose();
        onClose?.dispose();
      };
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
        on_close: onClose ? onClose.id : null,
      };
      try {
        host.gui?.openModal?.(JSON.stringify(spec));
      } catch (error) {
        disposeHandlers();
        throw error;
      }
      modalDisposers.set(opts.id, disposeHandlers);
      const life = createLifecycle(() => {
        if (modalDisposers.get(opts.id) === disposeHandlers) modalDisposers.delete(opts.id);
        disposeHandlers();
        host.gui?.closeModal?.(opts.id);
      });
      return life.dispose;
    },
    closeModal(modalId) {
      if (modalId) {
        modalDisposers.get(modalId)?.();
        modalDisposers.delete(modalId);
      } else {
        for (const dispose of modalDisposers.values()) dispose();
        modalDisposers.clear();
      }
      resolveHost().gui?.closeModal?.(modalId);
    },
    clearAll() {
      for (const dispose of guiRuleDisposers.values()) dispose();
      guiRuleDisposers.clear();
      for (const dispose of chatbarButtonDisposers.values()) dispose();
      chatbarButtonDisposers.clear();
      for (const dispose of contextMenuDisposers.values()) dispose();
      contextMenuDisposers.clear();
      for (const dispose of settingsSectionDisposers.values()) dispose();
      settingsSectionDisposers.clear();
      mountedButtons.clear();
      resolveHost().gui?.clearAll();
    },
  };

  const styles: StylesClient = {
    add(styleId, cssSource, layer = 1) {
      const host = resolveHost();
      host.styles.add(styleId, cssSource, layer);
      return () => host.styles.remove(styleId);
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

  const commands: CommandsClient = {
    register(def, handler) {
      const host = resolveHost();
      const full: CommandDef = {
        plugin_id: def.plugin_id ?? pluginIdOf(),
        name: def.name,
        description: def.description,
        options: def.options,
      };
      host.commands.register(JSON.stringify(full), (invJson) => {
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
      });
      return () => host.commands.unregisterAll();
    },
    unregisterAll: () => resolveHost().commands.unregisterAll(),
  };

  const registeredKeybinds = new Map<string, { def: KeybindDef; dispose: () => void }>();
  const keybinds: KeybindsClient = {
    register(def, onPress) {
      const host = resolveHost();
      registeredKeybinds.get(def.action_id)?.dispose();
      const click = bindClick(host, () => onPress());
      const full: KeybindDef = {
        action_id: def.action_id,
        plugin_id: pluginIdOf(),
        label: def.label,
        shortcut: def.shortcut,
        handler_id: click.id,
      };
      try {
        host.keybinds.register(JSON.stringify(full));
      } catch (error) {
        click.dispose();
        throw error;
      }
      const entry = { def: full, dispose: click.dispose };
      registeredKeybinds.set(full.action_id, entry);
      const life = createLifecycle(() => {
        click.dispose();
        if (registeredKeybinds.get(full.action_id) !== entry) return;
        registeredKeybinds.delete(full.action_id);
        host.keybinds.unregisterAll();
        for (const other of registeredKeybinds.values()) host.keybinds.register(JSON.stringify(other.def));
      });
      return life.dispose;
    },
    unregisterAll() {
      for (const entry of registeredKeybinds.values()) entry.dispose();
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
    account: createAccount(() => resolveHost().account, (run) => {
      const host = resolveHost();
      let dispose: (() => void) | null = null;
      const click = bindClick(host, (event) => {
        dispose?.();
        run(event);
      });
      dispose = click.dispose;
      return click.id;
    }),
    media: createMedia(() => resolveHost().media),
    messages: {
      ...createOutgoing(() => resolveHost().messages),
      ...createLoaded(() => resolveHost().messages),
    },
    timers: createTimers(() => resolveHost().timers),
    voice: createVoice(() => resolveHost().voice),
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
  };
}
