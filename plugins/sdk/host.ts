import { createAccount, type AccountClient } from "./api/account.ts";
import { createContextMenu, type ContextMenuClient } from "./api/context-menu.ts";
import { createExpressions, type ExpressionsClient } from "./api/expressions.ts";
import { createDecorate, type DecorateClient, type Decorator } from "./api/decorate.ts";
import { createDrawnHandlers, type Drawings, type DrawnHandlers } from "./api/drawn-handlers.ts";
import { createLoaded, type LoadedClient } from "./api/loaded.ts";
import { createMedia, type MediaClient } from "./api/media.ts";
import { createOutgoing, type OutgoingClient } from "./api/outgoing.ts";
import { createPresences, type PresencesClient } from "./api/presences.ts";
import { createTimers, type TimersClient } from "./api/timers.ts";
import { createTitleBar, type TitleBarClient } from "./api/title-bar.ts";
import { createVoice, type VoiceClient } from "./api/voice.ts";
import { parseJsonOrNull } from "./json.ts";
import type {
  ActivityRecord,
  ChannelRecord,
  ChatbarAnchor,
  ChatbarButtonSpec,
  CommandDef,
  CommandInvocation,
  CommandResult,
  DeleteKey,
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
  TitleBarButtonSpec,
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

function nothingDrawn(host: RawSunriseHost) {
  const handlers = createDrawnHandlers(host.slots?.offEvent && ((id) => host.slots.offEvent!(id)));
  return {
    handlers,
    rules: handlers.drawings(),
    slots: new Map<SlotId, Drawings>(),
    chatbar: handlers.drawings(),
    titleBar: handlers.drawings(),
    menuItems: handlers.drawings(),
    sections: handlers.drawings(),
    modals: handlers.drawings(),
    keybinds: handlers.drawings(),
    chatbarButtons: new Map<string, ChatbarButtonSpec>(),
    titleBarButtons: new Map<string, TitleBarButtonSpec>(),
    decorators: new Set<Decorator>(),
  };
}

const drawnByHost = new WeakMap<RawSunriseHost, ReturnType<typeof nothingDrawn>>();

function drawnOn(host: RawSunriseHost) {
  let drawn = drawnByHost.get(host);
  if (!drawn) drawnByHost.set(host, (drawn = nothingDrawn(host)));
  return drawn;
}

const commandsByHost = new WeakMap<RawSunriseHost, Map<string, () => void>>();

function commandsOn(host: RawSunriseHost) {
  let commands = commandsByHost.get(host);
  if (!commands) commandsByHost.set(host, (commands = new Map()));
  return commands;
}

const keybindsByHost = new WeakMap<RawSunriseHost, Map<string, KeybindDef>>();

function keybindsOn(host: RawSunriseHost) {
  let keybinds = keybindsByHost.get(host);
  if (!keybinds) keybindsByHost.set(host, (keybinds = new Map()));
  return keybinds;
}

const deleteOnClickByHost = new WeakMap<RawSunriseHost, symbol>();

type EventCallback = (event: UiEvent) => void;

const runWith = (callback: EventCallback) => (eventJson: string) =>
  callback(parseJsonOrNull<UiEvent>(eventJson) ?? "Click");

function runTracked(handlers: DrawnHandlers, id: HandlerId, callback: EventCallback, eventJson: string) {
  handlers.called(id);
  callback(parseJsonOrNull<UiEvent>(eventJson) ?? "Click");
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
  ): Promise<RestResponse>;
  get(path: string, headers?: Record<string, string>): Promise<RestResponse>;
  post(path: string, body?: unknown, headers?: Record<string, string>): Promise<RestResponse>;
  put(path: string, body?: unknown, headers?: Record<string, string>): Promise<RestResponse>;
  patch(path: string, body?: unknown, headers?: Record<string, string>): Promise<RestResponse>;
  delete(path: string, headers?: Record<string, string>): Promise<RestResponse>;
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
  getRelationship(userId: Snowflake | number): RelationshipRecord | null;
  getUsers(ids: (Snowflake | number)[]): UserRecord[];
  getGuilds(ids: (Snowflake | number)[]): GuildRecord[];
  findDmChannel(userId: Snowflake | number): ChannelRecord | null;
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
  deleteOnClick(key: DeleteKey): () => void;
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

export interface GuiClient extends ContextMenuClient, DecorateClient, TitleBarClient {
  prepend(selector: string, tree: VNode, ruleId?: string): () => void;
  append(selector: string, tree: VNode, ruleId?: string): () => void;
  /** Before the first element inside that has this name, or at the end if there is none. */
  insertBefore(selector: string, name: string, tree: VNode, ruleId?: string): () => void;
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
  expressions: ExpressionsClient;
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
      return () => {
        active = false;
      };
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
      return () => {
        active = false;
      };
    },
    async send(method, path, options) {
      const host = resolveHost();
      const headersJson = options?.headers ? JSON.stringify(options.headers) : undefined;
      const bodyStr =
        options?.body === undefined || options?.body === null
          ? null
          : typeof options.body === "string"
            ? options.body
            : JSON.stringify(options.body);
      const raw = await host.rest.send(method, path, headersJson, bodyStr);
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
      after: (ms, run) => void resolveHost().timers.after(ms, run),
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
    getRelationship: (userId) => {
      const raw = resolveHost().store;
      const target = toSnowflake(userId);
      if (typeof raw.getRelationship === "function") {
        return parseJsonOrNull<RelationshipRecord>(raw.getRelationship(target));
      }
      const all = parseJsonOrNull<RelationshipRecord[]>(raw.getRelationships()) ?? [];
      return all.find((r) => String(r.user_id) === target) ?? null;
    },
    getUsers: (ids) => {
      if (ids.length === 0) return [];
      const raw = resolveHost().store;
      if (typeof raw.getUsers === "function") {
        return parseJsonOrNull<UserRecord[]>(raw.getUsers(JSON.stringify(ids.map(toSnowflake)))) ?? [];
      }
      const out: UserRecord[] = [];
      for (const id of ids) {
        const user = parseJsonOrNull<UserRecord>(raw.getUser(toSnowflake(id)));
        if (user) out.push(user);
      }
      return out;
    },
    getGuilds: (ids) => {
      if (ids.length === 0) return [];
      const raw = resolveHost().store;
      if (typeof raw.getGuilds === "function") {
        return parseJsonOrNull<GuildRecord[]>(raw.getGuilds(JSON.stringify(ids.map(toSnowflake)))) ?? [];
      }
      const out: GuildRecord[] = [];
      for (const id of ids) {
        const guild = parseJsonOrNull<GuildRecord>(raw.getGuild(toSnowflake(id)));
        if (guild) out.push(guild);
      }
      return out;
    },
    findDmChannel: (userId) => {
      const raw = resolveHost().store;
      if (typeof raw.findDmChannel === "function") {
        return parseJsonOrNull<ChannelRecord>(raw.findDmChannel(toSnowflake(userId)));
      }
      return null;
    },
    isMessageDeleted: (id) => Boolean(resolveHost().store.isMessageDeleted(toSnowflake(id))),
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

  const drawnInSlot = (host: RawSunriseHost, slotId: SlotId) => {
    const { slots, handlers } = drawnOn(host);
    let drawn = slots.get(slotId);
    if (!drawn) slots.set(slotId, (drawn = handlers.drawings()));
    return drawn;
  };
  const unmountSlot = (host: RawSunriseHost, slotId: SlotId, target?: Snowflake) => {
    host.slots.unmount(slotId, target);
    if (target === undefined) drawnInSlot(host, slotId).dropAll();
    else drawnInSlot(host, slotId).drop(target);
  };
  const slots: SlotsClient = {
    mount(slotId, targetId, tree, opts) {
      const host = resolveHost();
      const flat = bindTreeHandlers(host, tree);
      const sf = toSnowflake(targetId);
      const intrinsicJson = opts?.intrinsicSize ? JSON.stringify(opts.intrinsicSize) : undefined;
      host.slots.mount(slotId, sf, JSON.stringify(flat.nodes), intrinsicJson, opts?.scrollPolicy ?? "Reserve");
      drawnInSlot(host, slotId).set(sf, flat.handlers.keys());
      return () => unmountSlot(host, slotId, sf);
    },
    mountTemplate(slotId, def) {
      const host = resolveHost();
      const onClickId = def.onClick == null ? null : bindClick(host, def.onClick);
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
      drawnInSlot(host, slotId).set("template", [onClickId]);
      return () => unmountSlot(host, slotId);
    },
    unmount: (slotId, targetId) =>
      unmountSlot(resolveHost(), slotId, targetId !== undefined ? toSnowflake(targetId) : undefined),
    status: (slotId) => resolveHost().slots.status(slotId),
    onEvent(handlerId, handler) {
      resolveHost().slots.onEvent(handlerId, (eventJson) => {
        handler(parseJsonOrNull<UiEvent>(eventJson) ?? "Click");
      });
    },
  };

  let nextRuleSeq = 1;
  const makeRuleId = (prefix: string, provided?: string) => provided ?? `${pluginIdOf()}:${prefix}:${nextRuleSeq++}`;
  const bindHandler = (host: RawSunriseHost, handlerId: HandlerId, callback: EventCallback) => {
    const { handlers } = drawnOn(host);
    const run = host.slots.offEvent ? runTracked.bind(null, handlers, handlerId, callback) : runWith(callback);
    host.slots.onEvent(handlerId, run);
    handlers.bound(handlerId);
  };
  const releaseHandlers = (host: RawSunriseHost, ids: Iterable<HandlerId | null>) => {
    const scratch = drawnOn(host).handlers.drawings();
    scratch.set("", ids);
    scratch.drop("");
  };
  const bindTreeHandlers = (host: RawSunriseHost, tree: VNode | null, startId = 1) => {
    const flat = flattenTree(tree, startId);
    for (const [handlerId, callback] of flat.handlers.entries()) bindHandler(host, handlerId, callback);
    return flat;
  };
  const keepRule = (host: RawSunriseHost, ruleId: string, flat: { handlers: Map<HandlerId, unknown> }) => {
    drawnOn(host).rules.set(ruleId, flat.handlers.keys());
    return () => removeRule(host, ruleId);
  };
  const removeRule = (host: RawSunriseHost, ruleId: string) => {
    host.gui?.removeRule(ruleId);
    drawnOn(host).rules.drop(ruleId);
  };
  const bindClick = (host: RawSunriseHost, onClick?: HandlerId | ((event: UiEvent) => void)): HandlerId => {
    if (typeof onClick === "number") return onClick;
    const id = allocateHandlerId();
    if (typeof onClick === "function") bindHandler(host, id, onClick);
    return id;
  };
  const bindOnce = (
    host: RawSunriseHost,
    callback: (event: UiEvent, stop: () => void) => void,
  ): { id: HandlerId; cancel: () => void } => {
    const id = allocateHandlerId();
    let done = false;
    const cancel = () => {
      if (done) return;
      done = true;
      host.slots.offEvent?.(id);
    };
    host.slots.onEvent(
      id,
      runWith((event) => {
        if (done) return;
        callback(event, cancel);
      }),
    );
    return { id, cancel };
  };

  const removeButton = (host: RawSunriseHost, buttonId: string) => {
    drawnOn(host).chatbarButtons.delete(buttonId);
    host.gui?.removeChatbarButton(buttonId);
    drawnOn(host).chatbar.drop(buttonId);
  };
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

  const closeModal = (host: RawSunriseHost, modalId?: string) => {
    host.gui?.closeModal?.(modalId);
    if (modalId === undefined) drawnOn(host).modals.dropAll();
    else drawnOn(host).modals.drop(modalId);
  };

  const contextMenu = createContextMenu({
    raw: () => resolveHost().gui,
    pluginId: pluginIdOf,
    bind: (run) => bindClick(resolveHost(), run),
    drawn: () => drawnOn(resolveHost()).menuItems,
    release: (ids) => releaseHandlers(resolveHost(), ids),
  });
  const gui: GuiClient = {
    ...createTitleBar(() => resolveHost().gui, {
      pluginId: pluginIdOf,
      bindClick: (onClick) => bindClick(resolveHost(), onClick),
      setIcon: applyIconRef,
      mounted: () => drawnOn(resolveHost()).titleBarButtons,
      drawn: () => drawnOn(resolveHost()).titleBar,
    }),
    ...contextMenu,
    ...createDecorate({
      raw: () => resolveHost().gui,
      menu: contextMenu,
      onEvent: (handlerId, handler) => slots.onEvent(handlerId, handler),
      flatten: (tree) => bindTreeHandlers(resolveHost(), tree),
      handlers: () => drawnOn(resolveHost()).handlers,
      running: () => drawnOn(resolveHost()).decorators,
      logError: (message) => resolveHost().log("error", message),
    }),
    prepend(selector, tree, ruleId) {
      const host = resolveHost();
      const id = makeRuleId("prepend", ruleId);
      const flat = bindTreeHandlers(host, tree);
      host.gui?.prepend(id, selector, JSON.stringify(flat.nodes));
      return keepRule(host, id, flat);
    },
    append(selector, tree, ruleId) {
      const host = resolveHost();
      const id = makeRuleId("append", ruleId);
      const flat = bindTreeHandlers(host, tree);
      host.gui?.append(id, selector, JSON.stringify(flat.nodes));
      return keepRule(host, id, flat);
    },
    insertBefore(selector, name, tree, ruleId) {
      const host = resolveHost();
      const id = makeRuleId("insert", ruleId);
      const flat = bindTreeHandlers(host, tree);
      host.gui?.insertBefore(id, selector, name, JSON.stringify(flat.nodes));
      return keepRule(host, id, flat);
    },
    replaceChildren(selector, tree, ruleId) {
      const host = resolveHost();
      const id = makeRuleId("replace", ruleId);
      const flat = bindTreeHandlers(host, tree);
      host.gui?.replaceChildren(id, selector, JSON.stringify(flat.nodes));
      return keepRule(host, id, flat);
    },
    removeChildren(selector, ruleId) {
      const host = resolveHost();
      const id = makeRuleId("clear", ruleId);
      host.gui?.removeChildren(id, selector);
      return () => host.gui?.removeRule(id);
    },
    hide(selector, ruleId) {
      const host = resolveHost();
      const id = makeRuleId("hide", ruleId);
      host.gui?.hide(id, selector);
      return () => host.gui?.removeRule(id);
    },
    patchStyle(selector, style, ruleId) {
      const host = resolveHost();
      const id = makeRuleId("style", ruleId);
      host.gui?.patchStyle(id, selector, JSON.stringify(normalizeStyle(style)));
      return () => host.gui?.removeRule(id);
    },
    removeRule: (ruleId) => removeRule(resolveHost(), ruleId),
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
      drawnOn(host).chatbarButtons.set(opts.id, spec);
      host.gui?.addChatbarButton(JSON.stringify(spec));
      drawnOn(host).chatbar.set(opts.id, [handlerId]);
      return () => removeButton(host, opts.id);
    },
    removeChatbarButton: (buttonId) => removeButton(resolveHost(), buttonId),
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
      drawnOn(host).chatbarButtons.set(opts.id, spec);
      host.gui?.addChatbarButton(JSON.stringify(spec));
      drawnOn(host).chatbar.set(opts.id, [handlerId]);
      return () => removeButton(host, opts.id);
    },
    updateChatbarButton(opts) {
      const host = resolveHost();
      const prev = drawnOn(host).chatbarButtons.get(opts.id);
      if (!prev) return;
      const spec: ChatbarButtonSpec = { ...prev };
      if (opts.anchor !== undefined) spec.anchor = opts.anchor;
      if (opts.tooltip !== undefined) spec.tooltip = opts.tooltip;
      if (opts.active !== undefined) spec.active = Boolean(opts.active);
      if (opts.onClick !== undefined) {
        spec.handler_id = bindClick(host, opts.onClick);
      }
      applyIconRef(opts.icon, false, spec);
      applyIconRef(opts.activeIcon, true, spec);
      drawnOn(host).chatbarButtons.set(opts.id, spec);
      host.gui?.addChatbarButton(JSON.stringify(spec));
      drawnOn(host).chatbar.set(opts.id, [spec.handler_id]);
    },
    unmountChatbarButton: (buttonId) => removeButton(resolveHost(), buttonId),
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
      drawnOn(host).sections.set(opts.id, flat.handlers.keys());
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
      const boundIds: (HandlerId | null)[] = [
        ...bodyFlat.handlers.keys(),
        ...(footerFlat?.handlers.keys() ?? []),
        onCloseId,
      ];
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
      try {
        host.gui?.openModal?.(JSON.stringify(spec));
      } catch (error) {
        releaseHandlers(host, boundIds);
        throw error;
      }
      drawnOn(host).modals.set(opts.id, boundIds);
      return () => closeModal(host, opts.id);
    },
    closeModal: (modalId) => closeModal(resolveHost(), modalId),
    clearAll() {
      const host = resolveHost();
      const { decorators, rules, chatbar, titleBar, menuItems, sections, modals, chatbarButtons, titleBarButtons } =
        drawnOn(host);
      for (const decorator of [...decorators]) decorator.stop();
      host.gui?.clearAll();
      chatbarButtons.clear();
      titleBarButtons.clear();
      for (const drawn of [rules, chatbar, titleBar, menuItems, sections, modals]) drawn.dropAll();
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
      const run = (invJson: string) => {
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
      const register = () => host.commands.register(JSON.stringify(full), run);
      register();
      const registered = commandsOn(host);
      const name = full.name.trim().replace(/^\/+/, "").toLowerCase();
      registered.set(name, register);
      return () => {
        if (registered.get(name) !== register) return;
        registered.delete(name);
        host.commands.unregisterAll();
        for (const registerOther of registered.values()) registerOther();
      };
    },
    unregisterAll() {
      const host = resolveHost();
      commandsOn(host).clear();
      host.commands.unregisterAll();
    },
  };

  const keybinds: KeybindsClient = {
    register(def, onPress) {
      const host = resolveHost();
      const handlerId = bindClick(host, () => onPress());
      const full: KeybindDef = {
        action_id: def.action_id,
        plugin_id: pluginIdOf(),
        label: def.label,
        shortcut: def.shortcut,
        handler_id: handlerId,
      };
      host.keybinds.register(JSON.stringify(full));
      const registered = keybindsOn(host);
      registered.set(full.action_id, full);
      drawnOn(host).keybinds.set(full.action_id, [handlerId]);
      return () => {
        if (registered.get(full.action_id) !== full) return;
        registered.delete(full.action_id);
        host.keybinds.unregisterAll();
        for (const other of registered.values()) host.keybinds.register(JSON.stringify(other));
        drawnOn(host).keybinds.drop(full.action_id);
      };
    },
    unregisterAll() {
      const host = resolveHost();
      keybindsOn(host).clear();
      host.keybinds.unregisterAll();
      drawnOn(host).keybinds.dropAll();
    },
  };

  const chat: ChatClient = {
    deleteOnClick(key) {
      const host = resolveHost();
      host.chat.deleteOnClick(key);
      const token = Symbol("deleteOnClick");
      deleteOnClickByHost.set(host, token);
      return () => {
        if (deleteOnClickByHost.get(host) !== token) return;
        deleteOnClickByHost.delete(host);
        host.chat.deleteOnClick(null);
      };
    },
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
      parseJsonOrNull<FetchResponse>(
        await resolveHost().fetch(url, options ? JSON.stringify(options) : undefined),
      ) ?? { status: 0, headers: {}, body: "" },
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
    account: createAccount(() => resolveHost().account, (run) => bindOnce(resolveHost(), run)),
    expressions: createExpressions(() => resolveHost().expressions, (run) => bindOnce(resolveHost(), run)),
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
