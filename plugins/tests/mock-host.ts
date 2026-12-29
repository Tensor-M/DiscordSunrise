import { createMockAccount } from "./mock-api/account.ts";
import { createMockExpressions } from "./mock-api/expressions.ts";
import { createMockContextMenu } from "./mock-api/context-menu.ts";
import { createMockDecorate } from "./mock-api/decorate.ts";
import { createMockLoaded } from "./mock-api/loaded.ts";
import { createMockMedia } from "./mock-api/media.ts";
import { createMockOutgoing } from "./mock-api/outgoing.ts";
import { createMockPresences } from "./mock-api/presences.ts";
import { createMockTimers } from "./mock-api/timers.ts";
import { createMockTitleBar } from "./mock-api/title-bar.ts";
import { createMockVoice } from "./mock-api/voice.ts";
import {
  setSunriseHost,
  type ChannelRecord,
  type CommandDef,
  type CommandInvocation,
  type CommandResult,
  type FetchResponse,
  type GatewayEvent,
  type GuildRecord,
  type KeybindDef,
  type MemberRecord,
  type MessageEdit,
  type MessageRecord,
  type NoticeLevel,
  type PresenceRecord,
  type RawSunriseHost,
  type ReadStateRecord,
  type RelationshipRecord,
  type DeleteKey,
  type ReplyMove,
  type RestRequest,
  type RestResponse,
  type ScrollPolicy,
  type SlotStatus,
  type TemplateDef,
  type TypingRecord,
  type UiEvent,
  type UiNode,
  type UserRecord,
  type VoiceStateRecord,
  type CurrentCall,
} from "@sunrise/sdk";

export interface MountedSlot {
  slotId: string;
  targetId: string;
  nodes: UiNode[];
  intrinsic: Record<string, unknown> | null;
  policy: ScrollPolicy;
}

export interface RecordedStyle {
  id: string;
  source: string;
  layer: number;
  enabled: boolean;
}

export interface RecordedNotice {
  level: NoticeLevel;
  message: string;
  durationMs: number;
}

export interface MockHostState {
  currentUserId: string | null;
  users: Map<string, UserRecord>;
  guilds: Map<string, GuildRecord>;
  channels: Map<string, ChannelRecord>;
  members: Map<string, MemberRecord>;
  messages: Map<string, MessageRecord>;
  messageEdits: Map<string, MessageEdit[]>;
  deletedMessages: Set<string>;
  voiceStates: Map<string, VoiceStateRecord>;
  currentCall: CurrentCall | null;
  presences: Map<string, PresenceRecord>;
  relationships: RelationshipRecord[];
  readStates: Map<string, ReadStateRecord>;
  typing: Map<string, TypingRecord[]>;

  meta: Map<string, Map<string, Map<string, string>>>;
  storage: Map<string, string>;
  secrets: Map<string, string>;
  styles: Map<string, RecordedStyle>;
  mountedSlots: Map<string, MountedSlot>;
  mountedTargets: Map<string, MountedSlot>;
  templates: TemplateDef[];
  guiRules: Map<string, { ruleId: string; selector: string; mode: string; name?: string; payload: any }>;
  svgAssets: Map<string, string>;
  chatbarButtons: Map<string, any>;
  settingsSections: any[];
  settingsSchemas: any[];
  modals: Map<string, any>;
  endpointRules: Map<string, any>;
  uiHandlers: Map<number, (eventJson: string) => void>;
  gatewayHandlers: { id: number; event: string; fn: (eventJson: string) => string | null | undefined }[];
  restReqHandlers: { id: number; fn: (reqJson: string) => string | boolean | null | undefined }[];
  restRespHandlers: { id: number; fn: (reqJson: string, respJson: string) => string | null | undefined }[];
  commands: Map<string, { def: CommandDef; fn: (invJson: string) => string }>;
  keybinds: KeybindDef[];
  replyMoves: ReplyMove[];
  deleteKey: DeleteKey | null;
  replays: { eventName: string; payload: any }[];
  sentRest: RestRequest[];
  fetchCalls: { url: string; options: any }[];
  rpcActivity: Record<string, any> | null;
  rpcClearCount: number;
  notices: RecordedNotice[];
  logs: { level: string; message: string }[];

  restResponder?: (req: RestRequest) => RestResponse | Promise<RestResponse>;
  fetchResponder?: (url: string, options: any) => FetchResponse | Promise<FetchResponse>;
}

const ALL_PERMISSIONS = [
  "STORE_READ",
  "GATEWAY_LISTEN",
  "GATEWAY_MUTATE",
  "GATEWAY_REPLAY",
  "REST_SEND",
  "REST_INTERCEPT",
  "UI_SLOTS",
  "STYLESHEETS",
  "STORAGE_KV",
  "STORAGE_SECRETS",
  "COMMANDS",
  "KEYBINDS",
  "EXTERNAL_FETCH",
  "LOCAL_IPC",
  "MESSAGE_BOX",
  "MESSAGE_SEND",
  "MEDIA_CONTROL",
  "ACCOUNT_ACTIONS",
  "VOICE_VOLUME",
  "ADD_EXPRESSIONS",
  "MESSAGE_DELETE",
];

/** What a plugin needs to call a function, or any function of a group. The same as in js_host.rs. */
const NEEDED_PERMISSIONS: Record<string, string | null> = {
  fetch: "EXTERNAL_FETCH",
  "gateway.on": "GATEWAY_LISTEN",
  "gateway.replay": "GATEWAY_REPLAY",
  rest: "REST_INTERCEPT",
  "rest.send": "REST_SEND",
  store: "STORE_READ",
  slots: "UI_SLOTS",
  "slots.status": null,
  "slots.onEvent": null,
  "slots.offEvent": null,
  gui: "UI_SLOTS",
  net: "REST_INTERCEPT",
  styles: "STYLESHEETS",
  storage: "STORAGE_KV",
  secrets: "STORAGE_SECRETS",
  commands: "COMMANDS",
  keybinds: "KEYBINDS",
  chat: "MESSAGE_BOX",
  "chat.deleteOnClick": "MESSAGE_DELETE",
  account: "ACCOUNT_ACTIONS",
  expressions: "ADD_EXPRESSIONS",
  media: "MEDIA_CONTROL",
  messages: "STORE_READ",
  "messages.onSend": "MESSAGE_SEND",
  "messages.offSend": "MESSAGE_SEND",
  voice: "VOICE_VOLUME",
  rpc: "LOCAL_IPC",
};

function refuseWithoutPermission(host: Record<string, any>, permissions: string[], group = "") {
  for (const [key, value] of Object.entries(host)) {
    const name = group ? `${group}.${key}` : key;
    if (typeof value === "object") {
      refuseWithoutPermission(value, permissions, name);
      continue;
    }
    const needed = name in NEEDED_PERMISSIONS ? NEEDED_PERMISSIONS[name] : NEEDED_PERMISSIONS[group];
    const isAllowed =
      permissions.includes(needed ?? "") ||
      (needed === "EXTERNAL_FETCH" && permissions.some((name) => name.startsWith("network:")));
    if (typeof value === "function" && needed && !isAllowed) {
      host[key] = () => {
        throw new Error(`${name} needs ${needed} in permissions`);
      };
    }
  }
}

export function createMockHost(pluginId = "test-plugin", permissions = ALL_PERMISSIONS) {
  let nextSubId = 1;
  const account = createMockAccount();
  const expressions = createMockExpressions((handlerId, eventJson) => state.uiHandlers.get(handlerId)?.(eventJson));
  const decorate = createMockDecorate((handlerId, eventJson) => state.uiHandlers.get(handlerId)?.(eventJson));
  const contextMenu = createMockContextMenu((handlerId, eventJson) => state.uiHandlers.get(handlerId)?.(eventJson));
  const loaded = createMockLoaded();
  const media = createMockMedia();
  const outgoing = createMockOutgoing();
  const timers = createMockTimers();
  const titleBar = createMockTitleBar();
  const voice = createMockVoice();
  const state: MockHostState = {
    currentUserId: "100000000000000001",
    users: new Map(),
    guilds: new Map(),
    channels: new Map(),
    members: new Map(),
    messages: new Map(),
    messageEdits: new Map(),
    deletedMessages: new Set(),
    voiceStates: new Map(),
    currentCall: null,
    presences: new Map(),
    relationships: [],
    readStates: new Map(),
    typing: new Map(),
    meta: new Map(),
    storage: new Map(),
    secrets: new Map(),
    styles: new Map(),
    mountedSlots: new Map(),
    mountedTargets: new Map(),
    templates: [],
    guiRules: new Map(),
    svgAssets: new Map(),
    chatbarButtons: new Map(),
    settingsSections: [],
    settingsSchemas: [],
    modals: new Map(),
    endpointRules: new Map(),
    uiHandlers: new Map(),
    gatewayHandlers: [],
    restReqHandlers: [],
    restRespHandlers: [],
    commands: new Map(),
    keybinds: [],
    replyMoves: [],
    deleteKey: null,
    replays: [],
    sentRest: [],
    fetchCalls: [],
    rpcActivity: null,
    rpcClearCount: 0,
    notices: [],
    logs: [],
  };

  const presences = createMockPresences(state.presences, (handlerId, eventJson) => state.uiHandlers.get(handlerId)?.(eventJson));
  const raw: RawSunriseHost = {
    pluginId,
    capabilities: () => permissions,
    log(level, message) {
      state.logs.push({ level, message });
    },
    gateway: {
      on(eventName, handler) {
        const id = nextSubId++;
        state.gatewayHandlers.push({ id, event: eventName, fn: handler });
        return id;
      },
      off(id) {
        state.gatewayHandlers = state.gatewayHandlers.filter((h) => h.id !== id);
      },
      replay(eventName, payloadJson) {
        state.replays.push({ eventName, payload: JSON.parse(payloadJson) });
      },
    },
    rest: {
      onRequest(handler) {
        const id = nextSubId++;
        state.restReqHandlers.push({ id, fn: handler });
        return id;
      },
      onResponse(handler) {
        const id = nextSubId++;
        state.restRespHandlers.push({ id, fn: handler });
        return id;
      },
      async send(method, path, headersJson, body) {
        const req: RestRequest = {
          method: method.toUpperCase() as RestRequest["method"],
          path,
          headers: headersJson ? (JSON.parse(headersJson) as Record<string, string>) : {},
          body: body ?? null,
        };
        state.sentRest.push(req);
        const resp = state.restResponder
          ? await state.restResponder(req)
          : { status: 200, headers: {}, body: "{}" };
        return JSON.stringify(resp);
      },
    },
    async fetch(url, optionsJson) {
      const host = `network:${url.split("/")[2]}`;
      if (!permissions.includes("EXTERNAL_FETCH") && !permissions.includes(host)) {
        throw new Error(`fetch needs ${host} in permissions`);
      }
      const options = optionsJson ? JSON.parse(optionsJson) : undefined;
      state.fetchCalls.push({ url, options });
      const resp = state.fetchResponder
        ? await state.fetchResponder(url, options)
        : { status: 200, headers: {}, body: "{}" };
      return JSON.stringify(resp);
    },
    store: {
      ...presences.raw,
      currentUserId: () => state.currentUserId,
      getUser: (id) => {
        const r = state.users.get(id);
        return r ? JSON.stringify(r) : null;
      },
      getGuild: (id) => {
        const r = state.guilds.get(id);
        return r ? JSON.stringify(r) : null;
      },
      getChannel: (id) => {
        const r = state.channels.get(id);
        return r ? JSON.stringify(r) : null;
      },
      getMember: (guildId, userId) => {
        const r = state.members.get(`${guildId}:${userId}`);
        return r ? JSON.stringify(r) : null;
      },
      getMessage: (id) => {
        const r = state.messages.get(id);
        return r ? JSON.stringify(r) : null;
      },
      currentCall: () => state.currentCall && JSON.stringify(state.currentCall),
      getVoiceState: (userId) => {
        const r = state.voiceStates.get(userId);
        return r ? JSON.stringify(r) : null;
      },
      getPresence: (userId) => {
        const r = state.presences.get(userId);
        return r ? JSON.stringify(r) : null;
      },
      getRelationships: () => JSON.stringify(state.relationships),
      getRelationship: (userId) => {
        const r = state.relationships.find((rel) => String(rel.user_id) === userId);
        return r ? JSON.stringify(r) : null;
      },
      getUsers: (idsJson) => {
        const ids = JSON.parse(idsJson) as string[];
        if (ids.length > 1001) {
          throw new Error("store.getUsers accepts at most 1001 ids");
        }
        const out: UserRecord[] = [];
        for (const id of ids) {
          const r = state.users.get(id);
          if (r) out.push(r);
        }
        return JSON.stringify(out);
      },
      getGuilds: (idsJson) => {
        const ids = JSON.parse(idsJson) as string[];
        if (ids.length > 500) {
          throw new Error("store.getGuilds accepts at most 500 ids");
        }
        const out: GuildRecord[] = [];
        for (const id of ids) {
          const r = state.guilds.get(id);
          if (r) out.push(r);
        }
        return JSON.stringify(out);
      },
      findDmChannel: (userId) => {
        for (const ch of state.channels.values()) {
          if (
            ch.channel_type === 1 &&
            ch.guild_id === null &&
            Array.isArray(ch.recipient_ids) &&
            ch.recipient_ids.some((recipientId) => String(recipientId) === userId)
          ) {
            return JSON.stringify(ch);
          }
        }
        return null;
      },
      isMessageDeleted: (id) => state.deletedMessages.has(id),
      getMessageEdits: (id) => JSON.stringify(state.messageEdits.get(id) ?? []),
      getReadState: (channelId) => {
        const r = state.readStates.get(channelId);
        return r ? JSON.stringify(r) : null;
      },
      getTyping: (channelId) => JSON.stringify(state.typing.get(channelId) ?? []),
      stats: () =>
        JSON.stringify({
          users: state.users.size,
          guilds: state.guilds.size,
          channels: state.channels.size,
          members: state.members.size,
          messages: state.messages.size,
          voice_states: state.voiceStates.size,
          presences: state.presences.size,
          relationships: state.relationships.length,
          deleted_messages: state.deletedMessages.size,
          edited_messages: state.messageEdits.size,
        }),
    },
    meta: {
      get(scope, id, key) {
        return state.meta.get(scope)?.get(id)?.get(key) ?? null;
      },
      set(scope, id, key, valueJson) {
        let sc = state.meta.get(scope);
        if (!sc) {
          sc = new Map();
          state.meta.set(scope, sc);
        }
        let rec = sc.get(id);
        if (!rec) {
          rec = new Map();
          sc.set(id, rec);
        }
        rec.set(key, valueJson);
      },
      remove(scope, id, key) {
        state.meta.get(scope)?.get(id)?.delete(key);
      },
      snapshot(scope, id) {
        const rec = state.meta.get(scope)?.get(id);
        if (!rec) return "{}";
        return JSON.stringify(Object.fromEntries(rec));
      },
      clear(scope) {
        if (scope) {
          state.meta.delete(scope);
        } else {
          state.meta.clear();
        }
      },
    },
    slots: {
      mount(slotId, targetIdStr, nodesJson, intrinsicJson, policy) {
        const entry: MountedSlot = {
          slotId,
          targetId: targetIdStr,
          nodes: JSON.parse(nodesJson) as UiNode[],
          intrinsic: intrinsicJson ? (JSON.parse(intrinsicJson) as Record<string, unknown>) : null,
          policy: policy ?? "Reserve",
        };
        state.mountedTargets.set(`${slotId}:${targetIdStr}`, entry);
        state.mountedSlots.set(slotId, entry);
      },
      mountTemplate(templateDefJson) {
        state.templates.push(JSON.parse(templateDefJson) as TemplateDef);
      },
      commit() {},
      unmount(slotId, targetIdStr) {
        if (targetIdStr !== undefined) {
          state.mountedTargets.delete(`${slotId}:${targetIdStr}`);
          let remaining: MountedSlot | undefined;
          for (const entry of state.mountedTargets.values()) {
            if (entry.slotId === slotId) {
              remaining = entry;
              break;
            }
          }
          if (remaining) {
            state.mountedSlots.set(slotId, remaining);
          } else {
            state.mountedSlots.delete(slotId);
          }
          return;
        }
        for (const [k, entry] of state.mountedTargets.entries()) {
          if (entry.slotId === slotId) {
            state.mountedTargets.delete(k);
          }
        }
        state.mountedSlots.delete(slotId);
      },
      status(): SlotStatus {
        return "ActiveNative";
      },
      onEvent(handlerId, handler) {
        state.uiHandlers.set(handlerId, handler);
      },
      offEvent(handlerId) {
        state.uiHandlers.delete(handlerId);
      },
    },
    gui: {
      ...contextMenu.raw,
      ...decorate.raw,
      ...titleBar.raw,
      prepend(ruleId, selector, nodesJson) {
        state.guiRules.set(ruleId, { ruleId, selector, mode: "prepend", payload: JSON.parse(nodesJson) });
      },
      append(ruleId, selector, nodesJson) {
        state.guiRules.set(ruleId, { ruleId, selector, mode: "append", payload: JSON.parse(nodesJson) });
      },
      insertBefore(ruleId, selector, name, nodesJson) {
        state.guiRules.set(ruleId, { ruleId, selector, mode: "insertBefore", name, payload: JSON.parse(nodesJson) });
      },
      replaceChildren(ruleId, selector, nodesJson) {
        state.guiRules.set(ruleId, { ruleId, selector, mode: "replaceChildren", payload: JSON.parse(nodesJson) });
      },
      removeChildren(ruleId, selector) {
        state.guiRules.set(ruleId, { ruleId, selector, mode: "removeChildren", payload: null });
      },
      hide(ruleId, selector) {
        state.guiRules.set(ruleId, { ruleId, selector, mode: "hide", payload: null });
      },
      patchStyle(ruleId, selector, styleJson) {
        state.guiRules.set(ruleId, { ruleId, selector, mode: "patchStyle", payload: JSON.parse(styleJson) });
      },
      removeRule(ruleId) {
        state.guiRules.delete(ruleId);
      },
      registerSvgAsset(assetPath, svgSource) {
        state.svgAssets.set(assetPath, svgSource);
      },
      addChatbarButton(buttonJson) {
        const parsed = JSON.parse(buttonJson);
        state.chatbarButtons.set(parsed.button_id, parsed);
      },
      removeChatbarButton(buttonId) {
        state.chatbarButtons.delete(buttonId);
      },
      registerSettingsSection(sectionJson) {
        state.settingsSections.push(JSON.parse(sectionJson));
      },
      registerSettingsSchema(defsJson) {
        state.settingsSchemas = JSON.parse(defsJson);
      },
      openModal(modalJson) {
        const parsed = JSON.parse(modalJson);
        state.modals.set(parsed.modal_id, parsed);
      },
      closeModal(modalId) {
        if (modalId) {
          state.modals.delete(modalId);
        } else {
          state.modals.clear();
        }
      },
      clearAll() {
        state.guiRules.clear();
        state.chatbarButtons.clear();
        titleBar.buttons.clear();
        contextMenu.clear();
        state.settingsSections = [];
        state.modals.clear();
        decorate.clear();
      },
    },
    net: {
      setEndpointRule(ruleJson) {
        const parsed = JSON.parse(ruleJson);
        state.endpointRules.set(parsed.rule_id, parsed);
      },
      removeEndpointRule(ruleId) {
        state.endpointRules.delete(ruleId);
      },
    },
    settings: {
      registerSchema(defsJson) {
        state.settingsSchemas = JSON.parse(defsJson);
      },
    },
    styles: {
      add(styleId, cssSource, layer = 1) {
        state.styles.set(styleId, { id: styleId, source: cssSource, layer, enabled: true });
      },
      remove(styleId) {
        state.styles.delete(styleId);
      },
      setEnabled(styleId, enabled) {
        const existing = state.styles.get(styleId);
        if (existing) existing.enabled = enabled;
      },
    },
    storage: {
      get: (key) => state.storage.get(key) ?? null,
      set: (key, valueJson) => {
        state.storage.set(key, valueJson);
      },
      delete: (key) => {
        state.storage.delete(key);
      },
      listKeys: (prefix = "") => JSON.stringify(Array.from(state.storage.keys()).filter((k) => k.startsWith(prefix))),
      bytesUsed: () => Array.from(state.storage.values()).reduce((sum, v) => sum + v.length, 0),
    },
    secrets: {
      get: (key) => state.secrets.get(key) ?? null,
      set: (key, value) => {
        state.secrets.set(key, value);
      },
      delete: (key) => {
        state.secrets.delete(key);
      },
    },
    commands: {
      register(commandDefJson, handler) {
        const def = JSON.parse(commandDefJson) as CommandDef;
        for (const { name, option_type, choices = [] } of def.options) {
          const type = { String: "string", Integer: "number", Number: "number" }[option_type as string];
          const isInteger = option_type === "Integer";
          if (choices.length > 25 || choices.some(({ value }) => typeof value !== type || (isInteger && !Number.isInteger(value)))) {
            throw new Error(`the choices of option '${name}' do not fit`);
          }
        }
        state.commands.set(def.name, { def, fn: handler });
      },
      unregisterAll() {
        state.commands.clear();
      },
    },
    keybinds: {
      register(keybindDefJson) {
        state.keybinds.push(JSON.parse(keybindDefJson) as KeybindDef);
      },
      unregisterAll() {
        state.keybinds = [];
      },
    },
    chat: {
      deleteOnClick(key) {
        state.deleteKey = key;
      },
      moveReply(replyJson) {
        state.replyMoves.push(JSON.parse(replyJson) as ReplyMove);
      },
    },
    account: account.raw,
    expressions: expressions.raw,
    media: media.raw,
    messages: { ...outgoing.raw, ...loaded.raw },
    timers: timers.raw,
    voice: voice.raw,
    rpc: {
      setActivity(activityJson) {
        state.rpcActivity = JSON.parse(activityJson) as Record<string, any>;
      },
      clearActivity() {
        state.rpcActivity = null;
        state.rpcClearCount += 1;
      },
    },
    notices: {
      show(level, message, durationMs = 4000) {
        state.notices.push({ level, message, durationMs });
      },
    },
  };

  refuseWithoutPermission(raw, permissions);
  setSunriseHost(raw);

  return {
    state,
    raw,
    account,
    expressions,
    contextMenu,
    decorate,
    loaded,
    media,
    outgoing,
    presences,
    timers,
    titleBar,
    voice,
    emitGateway(name: string, payload: Record<string, any>, synthetic = false): string {
      const event: GatewayEvent = {
        name,
        domain_id: 1,
        payload_json: JSON.stringify(payload),
        seq: 1,
        synthetic,
      };
      let current = event.payload_json;
      let outcome = "Pass";
      for (const h of state.gatewayHandlers) {
        if (h.event !== name) continue;
        const res = h.fn(JSON.stringify({ ...event, payload_json: current }));
        if (!res) continue;
        const parsed = JSON.parse(res);
        if (parsed === "Drop") return "Drop";
        if (parsed && typeof parsed === "object" && "MutateJson" in parsed) {
          current = parsed.MutateJson;
          outcome = res;
        }
      }
      return outcome;
    },
    emitRestRequest(req: RestRequest): RestRequest | false {
      let current = req;
      for (const h of state.restReqHandlers) {
        const res = h.fn(JSON.stringify(current));
        if (res === false || res === "cancel") return false;
        if (typeof res === "string") {
          current = JSON.parse(res) as RestRequest;
        }
      }
      return current;
    },
    emitRestResponse(req: RestRequest, resp: RestResponse): RestResponse {
      let current = resp;
      for (const h of state.restRespHandlers) {
        const res = h.fn(JSON.stringify(req), JSON.stringify(current));
        if (typeof res === "string") {
          current = JSON.parse(res) as RestResponse;
        }
      }
      return current;
    },
    runCommand(name: string, args: Record<string, any> = {}, channelId: string | null = "200", guildId: string | null = "300"): CommandResult {
      const entry = state.commands.get(name);
      if (!entry) throw new Error(`command not found: ${name}`);
      const inv: CommandInvocation = {
        command_name: name,
        channel_id: channelId,
        guild_id: guildId,
        args_json: JSON.stringify(args),
      };
      return JSON.parse(entry.fn(JSON.stringify(inv))) as CommandResult;
    },
    fireUiEvent(handlerId: number, event: UiEvent = "Click") {
      const handler = state.uiHandlers.get(handlerId);
      if (!handler) throw new Error(`handler not found: ${handlerId}`);
      handler(JSON.stringify(event));
    },
    cleanup() {
      setSunriseHost(null);
    },
  };
}
