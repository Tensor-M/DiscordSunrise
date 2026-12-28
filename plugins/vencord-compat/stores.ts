import {
  getRawHost,
  type ChannelRecord,
  type GuildRecord,
  type MemberRecord,
  type MessageEdit,
  type MessageRecord,
  type PresenceRecord,
  type ReadStateRecord,
  type RelationshipRecord,
  type RoleRecord,
  type Snowflake,
  type TypingRecord,
  type UserRecord,
  type VoiceStateRecord,
} from "@sunrise/sdk";
import { getSafeCompatClient } from "./client.ts";

export type StoreChangeListener = () => void;
type MaybeId = Snowflake | number | null | undefined;

export const MAX_MESSAGES_PER_CHANNEL = 100;
export const MAX_CACHED_CHANNELS = 100;
export const MAX_KNOWN_GUILDS = 500;
export const MAX_KNOWN_USERS = 1000;

let selectedChannelId: Snowflake | null = null;
let selectedGuildId: Snowflake | null = null;
let lastSelectedGuildId: Snowflake | null = null;
const channelMessageCache = new Map<Snowflake, MessageRecord[]>();
const knownGuildIds = new Set<Snowflake>();
const knownUserIds = new Set<Snowflake>();

interface StoreListenerRegistry {
  addChangeListener(listener: StoreChangeListener): void;
  removeChangeListener(listener: StoreChangeListener): void;
  emitChange(): void;
  clear(): void;
}

const allStoreListeners: StoreListenerRegistry[] = [];

function registerStoreListeners(): StoreListenerRegistry {
  const listeners = new Set<StoreChangeListener>();
  const registry: StoreListenerRegistry = {
    addChangeListener(listener: StoreChangeListener): void {
      if (typeof listener === "function") {
        listeners.add(listener);
      }
    },
    removeChangeListener(listener: StoreChangeListener): void {
      listeners.delete(listener);
    },
    emitChange(): void {
      for (const listener of [...listeners]) {
        try {
          listener();
        } catch (error) {
          safeClient()?.log("error", `a store listener failed: ${error}`);
        }
      }
    },
    clear(): void {
      listeners.clear();
    },
  };
  allStoreListeners.push(registry);
  return registry;
}

const userStoreListeners = registerStoreListeners();
const guildStoreListeners = registerStoreListeners();
const messageStoreListeners = registerStoreListeners();
const selectedChannelStoreListeners = registerStoreListeners();
const selectedGuildStoreListeners = registerStoreListeners();

function safeClient() {
  return getSafeCompatClient();
}

function normalizeId(id: MaybeId): Snowflake | null {
  if (id === null || id === undefined) return null;
  const str = String(id).trim();
  return str.length > 0 ? str : null;
}

function addBoundedSet(set: Set<Snowflake>, value: Snowflake, limit: number): boolean {
  if (set.has(value)) return false;
  set.add(value);
  while (set.size > limit) {
    const oldest = set.values().next().value;
    if (oldest === undefined) break;
    set.delete(oldest);
  }
  return true;
}

export function setSelectedContext(guildId: MaybeId, channelId: MaybeId): void {
  const nextGuild = normalizeId(guildId);
  const nextChannel = normalizeId(channelId);
  const guildChanged = nextGuild !== selectedGuildId;
  const channelChanged = nextChannel !== selectedChannelId;

  selectedGuildId = nextGuild;
  if (nextGuild !== null) {
    lastSelectedGuildId = nextGuild;
  }
  selectedChannelId = nextChannel;

  if (guildChanged) {
    selectedGuildStoreListeners.emitChange();
  }
  if (channelChanged || guildChanged) {
    selectedChannelStoreListeners.emitChange();
  }
}

export function indexMessage(message: MessageRecord): void {
  if (!message) return;
  const ch = normalizeId(message.channel_id);
  if (!ch) return;

  const existing = channelMessageCache.get(ch) ?? [];
  const msgId = normalizeId(message.id);
  const idx = msgId ? existing.findIndex((m) => normalizeId(m.id) === msgId) : -1;
  if (idx >= 0) {
    existing[idx] = message;
  } else {
    existing.push(message);
    if (existing.length > MAX_MESSAGES_PER_CHANNEL) {
      existing.splice(0, existing.length - MAX_MESSAGES_PER_CHANNEL);
    }
  }

  channelMessageCache.set(ch, existing);
  while (channelMessageCache.size > MAX_CACHED_CHANNELS) {
    const oldestChannel = channelMessageCache.keys().next().value;
    if (oldestChannel === undefined) break;
    channelMessageCache.delete(oldestChannel);
  }
  const gId = message.guild_id != null ? normalizeId(message.guild_id) : null;
  const guildAdded = gId !== null && addBoundedSet(knownGuildIds, gId, MAX_KNOWN_GUILDS);

  const authorId = normalizeId(message.author_id);
  const userAdded = authorId !== null && addBoundedSet(knownUserIds, authorId, MAX_KNOWN_USERS);

  messageStoreListeners.emitChange();
  if (guildAdded) {
    guildStoreListeners.emitChange();
  }
  if (userAdded) {
    userStoreListeners.emitChange();
  }
}

export function indexGuildId(guildId: MaybeId): void {
  const gId = normalizeId(guildId);
  if (!gId) return;
  if (addBoundedSet(knownGuildIds, gId, MAX_KNOWN_GUILDS)) {
    guildStoreListeners.emitChange();
  }
}

export function indexUserId(userId: MaybeId): void {
  const uId = normalizeId(userId);
  if (!uId) return;
  if (addBoundedSet(knownUserIds, uId, MAX_KNOWN_USERS)) {
    userStoreListeners.emitChange();
  }
}

export function resetCompatStoreState(): void {
  selectedChannelId = null;
  selectedGuildId = null;
  lastSelectedGuildId = null;
  channelMessageCache.clear();
  knownGuildIds.clear();
  knownUserIds.clear();
  for (const reg of allStoreListeners) {
    reg.clear();
  }
}

export const UserStore = {
  getCurrentUser(): UserRecord | null {
    const c = safeClient();
    if (!c) return null;
    const id = normalizeId(c.store.currentUserId());
    return id ? c.store.getUser(id) : null;
  },
  getUser(id: MaybeId): UserRecord | null {
    const uId = normalizeId(id);
    if (!uId) return null;
    const c = safeClient();
    return c ? c.store.getUser(uId) : null;
  },
  getUsers(): Record<string, UserRecord> {
    const c = safeClient();
    if (!c) return {};
    const ids: Snowflake[] = [];
    for (const id of knownUserIds) {
      ids.push(id);
    }
    const selfId = normalizeId(c.store.currentUserId());
    if (selfId && !knownUserIds.has(selfId)) {
      ids.push(selfId);
    }
    if (ids.length === 0) return {};
    const out: Record<string, UserRecord> = {};
    if (typeof c.store.getUsers === "function") {
      for (const user of c.store.getUsers(ids)) {
        const id = normalizeId(user.id);
        if (id) out[id] = user;
      }
      return out;
    }
    for (const id of ids) {
      const user = c.store.getUser(id);
      if (user) out[id] = user;
    }
    return out;
  },
  addChangeListener: userStoreListeners.addChangeListener,
  removeChangeListener: userStoreListeners.removeChangeListener,
};

export const GuildStore = {
  getGuild(id: MaybeId): GuildRecord | null {
    const gId = normalizeId(id);
    if (!gId) return null;
    const c = safeClient();
    return c ? c.store.getGuild(gId) : null;
  },
  getGuilds(): Record<string, GuildRecord> {
    const c = safeClient();
    if (!c) return {};
    if (knownGuildIds.size === 0) return {};
    const ids = Array.from(knownGuildIds);
    const out: Record<string, GuildRecord> = {};
    if (typeof c.store.getGuilds === "function") {
      for (const guild of c.store.getGuilds(ids)) {
        const id = normalizeId(guild.id);
        if (id) out[id] = guild;
      }
      return out;
    }
    for (const id of ids) {
      const guild = c.store.getGuild(id);
      if (guild) out[id] = guild;
    }
    return out;
  },
  getRoles(guildId: MaybeId): Record<string, RoleRecord> {
    const gId = normalizeId(guildId);
    if (!gId) return {};
    const c = safeClient();
    return c ? (c.store.getGuild(gId)?.roles ?? {}) : {};
  },
  getRole(guildId: MaybeId, roleId: MaybeId): RoleRecord | null {
    const gId = normalizeId(guildId);
    const rId = normalizeId(roleId);
    if (!gId || !rId) return null;
    const c = safeClient();
    if (!c) return null;
    const roles = c.store.getGuild(gId)?.roles;
    if (!roles) return null;
    return roles[rId] ?? null;
  },
  addChangeListener: guildStoreListeners.addChangeListener,
  removeChangeListener: guildStoreListeners.removeChangeListener,
};

export const ChannelStore = {
  getChannel(id: MaybeId): ChannelRecord | null {
    const chId = normalizeId(id);
    if (!chId) return null;
    const c = safeClient();
    return c ? c.store.getChannel(chId) : null;
  },
  getDMFromUserId(userId: MaybeId): ChannelRecord | null {
    const target = normalizeId(userId);
    if (!target) return null;
    const c = safeClient();
    if (!c) return null;
    if (typeof getRawHost().store.findDmChannel === "function" && typeof c.store.findDmChannel === "function") {
      return c.store.findDmChannel(target);
    }
    for (const id of channelMessageCache.keys()) {
      const ch = c.store.getChannel(id);
      if (
        ch &&
        ch.channel_type === 1 &&
        ch.guild_id === null &&
        Array.isArray(ch.recipient_ids) &&
        ch.recipient_ids.some((recipientId) => normalizeId(recipientId) === target)
      ) {
        return ch;
      }
    }
    return null;
  },
};

export const GuildMemberStore = {
  getMember(guildId: MaybeId, userId: MaybeId): MemberRecord | null {
    const gId = normalizeId(guildId);
    const uId = normalizeId(userId);
    if (!gId || !uId) return null;
    const c = safeClient();
    return c ? c.store.getMember(gId, uId) : null;
  },
  getNick(guildId: MaybeId, userId: MaybeId): string | null {
    const gId = normalizeId(guildId);
    const uId = normalizeId(userId);
    if (!gId || !uId) return null;
    const c = safeClient();
    return c ? (c.store.getMember(gId, uId)?.nick ?? null) : null;
  },
  getSelfMember(guildId: MaybeId): MemberRecord | null {
    const gId = normalizeId(guildId);
    if (!gId) return null;
    const c = safeClient();
    if (!c) return null;
    const selfId = normalizeId(c.store.currentUserId());
    if (!selfId) return null;
    return c.store.getMember(gId, selfId);
  },
  getMemberHighestRole(guildId: MaybeId, userId: MaybeId): RoleRecord | null {
    const gId = normalizeId(guildId);
    const uId = normalizeId(userId);
    if (!gId || !uId) return null;
    const c = safeClient();
    if (!c) return null;
    const guild = c.store.getGuild(gId);
    const member = c.store.getMember(gId, uId);
    if (!guild || !member || !guild.roles || !Array.isArray(member.roles)) return null;
    let best: RoleRecord | null = null;
    for (const roleId of member.roles) {
      const rId = normalizeId(roleId);
      if (!rId) continue;
      const role = guild.roles[rId];
      if (!role) continue;
      if (!best || role.position > best.position) {
        best = role;
      }
    }
    return best;
  },
};

export const MessageStore = {
  getMessage(_channelId: MaybeId, messageId: MaybeId): MessageRecord | null {
    const mId = normalizeId(messageId);
    if (!mId) return null;
    const c = safeClient();
    return c ? c.store.getMessage(mId) : null;
  },
  getMessages(channelId: MaybeId): MessageRecord[] {
    const chId = normalizeId(channelId);
    if (!chId) return [];
    const list = channelMessageCache.get(chId);
    return list ? [...list] : [];
  },
  isDeleted(messageId: MaybeId): boolean {
    const mId = normalizeId(messageId);
    if (!mId) return false;
    const c = safeClient();
    return c ? c.store.isMessageDeleted(mId) : false;
  },
  getEdits(messageId: MaybeId): MessageEdit[] {
    const mId = normalizeId(messageId);
    if (!mId) return [];
    const c = safeClient();
    return c ? c.store.getMessageEdits(mId) : [];
  },
  addChangeListener: messageStoreListeners.addChangeListener,
  removeChangeListener: messageStoreListeners.removeChangeListener,
};

export const VoiceStateStore = {
  getVoiceStateForUser(userId: MaybeId): VoiceStateRecord | null {
    const uId = normalizeId(userId);
    if (!uId) return null;
    const c = safeClient();
    return c ? c.store.getVoiceState(uId) : null;
  },
  getVoiceState(guildId: MaybeId, userId: MaybeId): VoiceStateRecord | null {
    const uId = normalizeId(userId);
    if (!uId) return null;
    const c = safeClient();
    if (!c) return null;
    const vs = c.store.getVoiceState(uId);
    if (!vs) return null;
    const gId = normalizeId(guildId);
    if (gId !== null && normalizeId(vs.guild_id) !== gId) return null;
    return vs;
  },
  isInChannel(userId: MaybeId, channelId: MaybeId): boolean {
    const uId = normalizeId(userId);
    const chId = normalizeId(channelId);
    if (!uId || !chId) return false;
    const c = safeClient();
    if (!c) return false;
    const vs = c.store.getVoiceState(uId);
    return Boolean(vs && vs.channel_id != null && normalizeId(vs.channel_id) === chId);
  },
};

export const PresenceStore = {
  getPresence(userId: MaybeId): PresenceRecord | null {
    const uId = normalizeId(userId);
    if (!uId) return null;
    const c = safeClient();
    return c ? c.store.getPresence(uId) : null;
  },
  getStatus(userId: MaybeId): string {
    const uId = normalizeId(userId);
    if (!uId) return "offline";
    const c = safeClient();
    return c ? (c.store.getPresence(uId)?.status ?? "offline") : "offline";
  },
  getClientStatus(userId: MaybeId): Record<string, string> {
    const uId = normalizeId(userId);
    if (!uId) return {};
    const c = safeClient();
    if (!c) return {};
    const p = c.store.getPresence(uId);
    if (!p) return {};
    const out: Record<string, string> = {};
    if (p.desktop_status) out.desktop = p.desktop_status;
    if (p.mobile_status) out.mobile = p.mobile_status;
    if (p.web_status) out.web = p.web_status;
    if (p.embedded_status) out.embedded = p.embedded_status;
    if (p.vr_status) out.vr = p.vr_status;
    return out;
  },
  getActivities(userId: MaybeId) {
    const uId = normalizeId(userId);
    if (!uId) return [];
    const c = safeClient();
    if (!c) return [];
    const activities = c.store.getPresence(uId)?.activities;
    return Array.isArray(activities) ? activities : [];
  },
};

export const RelationshipStore = {
  getRelationships(): RelationshipRecord[] {
    const c = safeClient();
    return c ? c.store.getRelationships() : [];
  },
  getRelationshipType(userId: MaybeId): number {
    const target = normalizeId(userId);
    if (!target) return 0;
    const c = safeClient();
    if (!c) return 0;
    if (typeof c.store.getRelationship === "function") {
      const rel = c.store.getRelationship(target);
      return rel ? rel.relationship_type : 0;
    }
    const rel = c.store.getRelationships().find((r) => normalizeId(r.user_id) === target);
    return rel ? rel.relationship_type : 0;
  },
  isFriend(userId: MaybeId): boolean {
    return RelationshipStore.getRelationshipType(userId) === 1;
  },
  isBlocked(userId: MaybeId): boolean {
    return RelationshipStore.getRelationshipType(userId) === 2;
  },
  getFriendIDs(): Snowflake[] {
    const c = safeClient();
    if (!c) return [];
    return c.store
      .getRelationships()
      .filter((r) => r.relationship_type === 1 && normalizeId(r.user_id) !== null)
      .map((r) => String(r.user_id));
  },
};

export const SelectedChannelStore = {
  getChannelId(): Snowflake | null {
    return selectedChannelId;
  },
  getCurrentlySelectedChannelId(): Snowflake | null {
    return selectedChannelId;
  },
  getGuildId(): Snowflake | null {
    return selectedGuildId;
  },
  getVoiceChannelId(): Snowflake | null {
    const c = safeClient();
    if (!c) return null;
    const selfId = normalizeId(c.store.currentUserId());
    if (!selfId) return null;
    const vs = c.store.getVoiceState(selfId);
    return vs?.channel_id != null ? normalizeId(vs.channel_id) : null;
  },
  addChangeListener: selectedChannelStoreListeners.addChangeListener,
  removeChangeListener: selectedChannelStoreListeners.removeChangeListener,
};

export const SelectedGuildStore = {
  getGuildId(): Snowflake | null {
    return selectedGuildId;
  },
  getLastSelectedGuildId(): Snowflake | null {
    return lastSelectedGuildId;
  },
  addChangeListener: selectedGuildStoreListeners.addChangeListener,
  removeChangeListener: selectedGuildStoreListeners.removeChangeListener,
};

export const ReadStateStore = {
  getReadState(channelId: MaybeId): ReadStateRecord | null {
    const chId = normalizeId(channelId);
    if (!chId) return null;
    const c = safeClient();
    return c ? c.store.getReadState(chId) : null;
  },
  getMentionCount(channelId: MaybeId): number {
    const chId = normalizeId(channelId);
    if (!chId) return 0;
    const c = safeClient();
    return c ? (c.store.getReadState(chId)?.mention_count ?? 0) : 0;
  },
};

export const TypingStore = {
  getTypingUsers(channelId: MaybeId): TypingRecord[] {
    const chId = normalizeId(channelId);
    if (!chId) return [];
    const c = safeClient();
    return c ? c.store.getTyping(chId) : [];
  },
  isTyping(channelId: MaybeId, userId: MaybeId): boolean {
    const chId = normalizeId(channelId);
    const target = normalizeId(userId);
    if (!chId || !target) return false;
    const c = safeClient();
    if (!c) return false;
    return c.store.getTyping(chId).some((t) => normalizeId(t.user_id) === target);
  },
};
