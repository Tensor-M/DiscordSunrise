import {
  createSunriseClient,
  type ChannelRecord,
  type GuildRecord,
  type MemberRecord,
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

let selectedChannelId: Snowflake | null = null;
let selectedGuildId: Snowflake | null = null;
const channelMessageCache = new Map<Snowflake, MessageRecord[]>();
const knownGuildIds = new Set<Snowflake>();
const knownUserIds = new Set<Snowflake>();

function client() {
  return createSunriseClient();
}

export function setSelectedContext(guildId: Snowflake | null, channelId: Snowflake | null): void {
  selectedGuildId = guildId;
  selectedChannelId = channelId;
}

export function indexMessage(message: MessageRecord): void {
  const ch = String(message.channel_id);
  const existing = channelMessageCache.get(ch) ?? [];
  const idx = existing.findIndex((m) => String(m.id) === String(message.id));
  if (idx >= 0) {
    existing[idx] = message;
  } else {
    existing.push(message);
  }
  channelMessageCache.set(ch, existing);
  if (message.guild_id !== null) knownGuildIds.add(String(message.guild_id));
  knownUserIds.add(String(message.author_id));
}

export function indexGuildId(guildId: Snowflake): void {
  knownGuildIds.add(String(guildId));
}

export function indexUserId(userId: Snowflake): void {
  knownUserIds.add(String(userId));
}

export function resetCompatStoreState(): void {
  selectedChannelId = null;
  selectedGuildId = null;
  channelMessageCache.clear();
  knownGuildIds.clear();
  knownUserIds.clear();
}

export const UserStore = {
  getCurrentUser(): UserRecord | null {
    const id = client().store.currentUserId();
    return id ? client().store.getUser(id) : null;
  },
  getUser(id: Snowflake | number): UserRecord | null {
    return client().store.getUser(id);
  },
  getUsers(): Record<string, UserRecord> {
    const out: Record<string, UserRecord> = {};
    for (const id of knownUserIds) {
      const user = client().store.getUser(id);
      if (user) out[id] = user;
    }
    const selfId = client().store.currentUserId();
    if (selfId) {
      const self = client().store.getUser(selfId);
      if (self) out[selfId] = self;
    }
    return out;
  },
};

export const GuildStore = {
  getGuild(id: Snowflake | number): GuildRecord | null {
    return client().store.getGuild(id);
  },
  getGuilds(): Record<string, GuildRecord> {
    const out: Record<string, GuildRecord> = {};
    for (const id of knownGuildIds) {
      const guild = client().store.getGuild(id);
      if (guild) out[id] = guild;
    }
    return out;
  },
  getRoles(guildId: Snowflake | number): Record<string, RoleRecord> {
    return client().store.getGuild(guildId)?.roles ?? {};
  },
  getRole(guildId: Snowflake | number, roleId: Snowflake | number): RoleRecord | null {
    const roles = client().store.getGuild(guildId)?.roles;
    if (!roles) return null;
    return roles[String(roleId)] ?? null;
  },
};

export const ChannelStore = {
  getChannel(id: Snowflake | number): ChannelRecord | null {
    return client().store.getChannel(id);
  },
  getDMFromUserId(userId: Snowflake | number): ChannelRecord | null {
    const target = String(userId);
    for (const id of channelMessageCache.keys()) {
      const ch = client().store.getChannel(id);
      if (ch && ch.guild_id === null && ch.name === target) return ch;
    }
    return null;
  },
};

export const GuildMemberStore = {
  getMember(guildId: Snowflake | number, userId: Snowflake | number): MemberRecord | null {
    return client().store.getMember(guildId, userId);
  },
  getNick(guildId: Snowflake | number, userId: Snowflake | number): string | null {
    return client().store.getMember(guildId, userId)?.nick ?? null;
  },
  getSelfMember(guildId: Snowflake | number): MemberRecord | null {
    const selfId = client().store.currentUserId();
    if (!selfId) return null;
    return client().store.getMember(guildId, selfId);
  },
  getMemberHighestRole(guildId: Snowflake | number, userId: Snowflake | number): RoleRecord | null {
    const guild = client().store.getGuild(guildId);
    const member = client().store.getMember(guildId, userId);
    if (!guild || !member) return null;
    let best: RoleRecord | null = null;
    for (const roleId of member.roles) {
      const role = guild.roles[String(roleId)];
      if (!role) continue;
      if (!best || role.position > best.position) {
        best = role;
      }
    }
    return best;
  },
};

export const MessageStore = {
  getMessage(_channelId: Snowflake | number, messageId: Snowflake | number): MessageRecord | null {
    return client().store.getMessage(messageId);
  },
  getMessages(channelId: Snowflake | number): MessageRecord[] {
    return channelMessageCache.get(String(channelId)) ?? [];
  },
  isDeleted(messageId: Snowflake | number): boolean {
    return client().store.isMessageDeleted(messageId);
  },
  getEdits(messageId: Snowflake | number) {
    return client().store.getMessageEdits(messageId);
  },
};

export const VoiceStateStore = {
  getVoiceStateForUser(userId: Snowflake | number): VoiceStateRecord | null {
    return client().store.getVoiceState(userId);
  },
  getVoiceState(_guildId: Snowflake | number, userId: Snowflake | number): VoiceStateRecord | null {
    return client().store.getVoiceState(userId);
  },
  isInChannel(userId: Snowflake | number, channelId: Snowflake | number): boolean {
    const vs = client().store.getVoiceState(userId);
    return Boolean(vs && vs.channel_id !== null && String(vs.channel_id) === String(channelId));
  },
};

export const PresenceStore = {
  getPresence(userId: Snowflake | number): PresenceRecord | null {
    return client().store.getPresence(userId);
  },
  getStatus(userId: Snowflake | number): string {
    return client().store.getPresence(userId)?.status ?? "offline";
  },
  getClientStatus(userId: Snowflake | number): Record<string, string> {
    const p = client().store.getPresence(userId);
    if (!p) return {};
    const out: Record<string, string> = {};
    if (p.desktop_status) out.desktop = p.desktop_status;
    if (p.mobile_status) out.mobile = p.mobile_status;
    if (p.web_status) out.web = p.web_status;
    if (p.embedded_status) out.embedded = p.embedded_status;
    if (p.vr_status) out.vr = p.vr_status;
    return out;
  },
  getActivities(userId: Snowflake | number) {
    return client().store.getPresence(userId)?.activities ?? [];
  },
};

export const RelationshipStore = {
  getRelationships(): RelationshipRecord[] {
    return client().store.getRelationships();
  },
  getRelationshipType(userId: Snowflake | number): number {
    const target = String(userId);
    const rel = client().store.getRelationships().find((r) => String(r.user_id) === target);
    return rel ? rel.relationship_type : 0;
  },
  isFriend(userId: Snowflake | number): boolean {
    return RelationshipStore.getRelationshipType(userId) === 1;
  },
  isBlocked(userId: Snowflake | number): boolean {
    return RelationshipStore.getRelationshipType(userId) === 2;
  },
  getFriendIDs(): Snowflake[] {
    return client()
      .store.getRelationships()
      .filter((r) => r.relationship_type === 1)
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
    const selfId = client().store.currentUserId();
    if (!selfId) return null;
    const vs = client().store.getVoiceState(selfId);
    return vs?.channel_id !== null && vs?.channel_id !== undefined ? String(vs.channel_id) : null;
  },
};

export const ReadStateStore = {
  getReadState(channelId: Snowflake | number): ReadStateRecord | null {
    return client().store.getReadState(channelId);
  },
  getMentionCount(channelId: Snowflake | number): number {
    return client().store.getReadState(channelId)?.mention_count ?? 0;
  },
};

export const TypingStore = {
  getTypingUsers(channelId: Snowflake | number): TypingRecord[] {
    return client().store.getTyping(channelId);
  },
  isTyping(channelId: Snowflake | number, userId: Snowflake | number): boolean {
    const target = String(userId);
    return client().store.getTyping(channelId).some((t) => String(t.user_id) === target);
  },
};
