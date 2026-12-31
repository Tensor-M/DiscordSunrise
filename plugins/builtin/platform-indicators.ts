import {
  OptionType,
  definePlugin,
  definePluginSettings,
  ui,
  type Decorator,
  type PresenceRecord,
  type Snowflake,
  type SunriseClient,
  type UserRecord,
  type VNode,
} from "@sunrise/sdk";

export const settings = definePluginSettings({
  showInChat: {
    type: OptionType.BOOLEAN,
    title: "Show in chat",
    description: "Next to the name above a message.",
    default: true,
  },
});

type DeviceField = "desktop_status" | "web_status" | "mobile_status" | "embedded_status" | "vr_status";

const svg = (path: string) =>
  `<svg xmlns="http://www.w3.org/2000/svg" fill="none" viewBox="0 0 24 24" width="24" height="24"><path fill="#000" fill-rule="evenodd" d="${path}" clip-rule="evenodd"/></svg>`;

interface Device {
  field: DeviceField;
  name: string;
  icon: string;
  svg: string;
}

export const DEVICES: Device[] = [
  {
    field: "desktop_status",
    name: "Desktop",
    icon: "device-desktop",
    svg: svg(
      "M5 3a3 3 0 0 0-3 3v8a3 3 0 0 0 3 3h5v2H8a1 1 0 1 0 0 2h8a1 1 0 1 0 0-2h-2v-2h5a3 3 0 0 0 3-3V6a3 3 0 0 0-3-3H5Z",
    ),
  },
  {
    field: "web_status",
    name: "Browser",
    icon: "device-browser",
    svg: svg(
      "M5 3a3 3 0 0 0-3 3v12a3 3 0 0 0 3 3h14a3 3 0 0 0 3-3V6a3 3 0 0 0-3-3H5Zm15 7H4v8a1 1 0 0 0 1 1h14a1 1 0 0 0 1-1v-8ZM6.5 8a1.25 1.25 0 1 0 0-2.5 1.25 1.25 0 0 0 0 2.5Zm5.25-1.25a1.25 1.25 0 1 1-2.5 0 1.25 1.25 0 0 1 2.5 0Z",
    ),
  },
  {
    field: "mobile_status",
    name: "Phone",
    icon: "device-phone",
    svg: svg(
      "M8 1a3 3 0 0 0-3 3v16a3 3 0 0 0 3 3h8a3 3 0 0 0 3-3V4a3 3 0 0 0-3-3H8Zm5.5 18.5a1.5 1.5 0 1 1-3 0 1.5 1.5 0 0 1 3 0Z",
    ),
  },
  {
    field: "embedded_status",
    name: "Console",
    icon: "device-console",
    svg: svg(
      "M7.5 5A5.5 5.5 0 0 0 2 10.5V16a3 3 0 0 0 5.4 1.8L9.5 15h5l2.1 2.8A3 3 0 0 0 22 16v-5.5A5.5 5.5 0 0 0 16.5 5h-9ZM8 7.5a1 1 0 0 1 1 1v.5h.5a1 1 0 1 1 0 2H9v.5a1 1 0 1 1-2 0V11h-.5a1 1 0 1 1 0-2H7v-.5a1 1 0 0 1 1-1ZM17.5 10a1.5 1.5 0 1 1-3 0 1.5 1.5 0 0 1 3 0Z",
    ),
  },
  {
    field: "vr_status",
    name: "VR headset",
    icon: "device-vr",
    svg: svg(
      "M5 6a3 3 0 0 0-3 3v6a3 3 0 0 0 3 3h2.7a3 3 0 0 0 2.3-1.08l1.23-1.48a1 1 0 0 1 1.54 0L14 16.92A3 3 0 0 0 16.3 18H19a3 3 0 0 0 3-3V9a3 3 0 0 0-3-3H5Zm4.5 5.5a2 2 0 1 1-4 0 2 2 0 0 1 4 0Zm9 0a2 2 0 1 1-4 0 2 2 0 0 1 4 0Z",
    ),
  },
];

const STATUSES: Record<string, { name: string; color: string }> = {
  online: { name: "Online", color: "icon-status-online" },
  idle: { name: "Idle", color: "icon-status-idle" },
  dnd: { name: "Do Not Disturb", color: "icon-status-dnd" },
};
const STREAMING = 1;
const STREAMING_COLOR = "#9147ff";

const DIRECT_MESSAGE = 1;
const ICON_SIZE = 14;
const MAX_DRAWN = 2048;
const MAX_BATCH_USERS = 1000;

interface Place {
  isInChat?: boolean;
  isMessageKeyed?: boolean;
  prefix: string;
  space: number;
  height?: number;
  beside?: "name";
  userOf(ctx: SunriseClient, id: Snowflake): Snowflake | null;
}

const PLACES: Place[] = [
  { prefix: "member-row-", space: 0, beside: "name", userOf: (_, id) => id },
  { isInChat: true, isMessageKeyed: true, prefix: "message-header-", space: 0, height: 22, beside: "name", userOf: authorOf },
  { prefix: "dm-name-box-", space: 4, userOf: recipientOf },
  { prefix: "profile-card-", space: 4, beside: "name", userOf: (_, id) => id },
];

function authorOf(ctx: SunriseClient, messageId: Snowflake): Snowflake | null {
  const message = ctx.store.getMessage(messageId);
  return message && String(message.author_id);
}

function recipientOf(ctx: SunriseClient, channelId: Snowflake): Snowflake | null {
  const channel = ctx.store.getChannel(channelId);
  if (channel?.channel_type !== DIRECT_MESSAGE || channel.recipient_ids.length !== 1) return null;
  return String(channel.recipient_ids[0]);
}

interface ShownDevice {
  icon: string;
  tooltip: string;
  color: string;
}

export function devicesOf(presence: PresenceRecord): ShownDevice[] {
  const isStreaming = presence.activities.some((activity) => activity.activity_type === STREAMING);
  return DEVICES.flatMap(({ field, name, icon }) => {
    const known = STATUSES[presence[field] ?? ""];
    if (!known) return [];
    return {
      icon,
      tooltip: `${name}: ${known.name}${isStreaming ? " (streaming)" : ""}`,
      color: isStreaming ? STREAMING_COLOR : known.color,
    };
  });
}

interface BatchData {
  presenceByUser: Map<Snowflake, PresenceRecord>;
  userById: Map<Snowflake, UserRecord>;
}

function shownDevices(ctx: SunriseClient, userId: Snowflake, batch?: BatchData | null): ShownDevice[] {
  if (batch) {
    const presence = batch.presenceByUser.get(userId);
    return presence && !batch.userById.get(userId)?.bot ? devicesOf(presence) : [];
  }
  const presence = ctx.store.getPresence(userId);
  return presence && !ctx.store.getUser(userId)?.bot ? devicesOf(presence) : [];
}

function draw(
  ctx: SunriseClient,
  icons: Map<string, string>,
  userId: Snowflake,
  { space, height }: Place,
  batch?: BatchData | null,
): VNode | null {
  const devices = shownDevices(ctx, userId, batch);
  if (devices.length === 0) return null;
  return ui.row(
    { classes: ["platform-indicators"], style: { gap: 2, alignItems: "center", height, margin: { top: 0, right: 0, bottom: 0, left: space } } },
    ...devices.map(({ icon, tooltip, color }) =>
      ui.row({ tooltip }, ui.icon(icons.get(icon)!, { style: { width: ICON_SIZE, fg: color } })),
    ),
  );
}

type Draw = (id: Snowflake) => VNode | null;
type Prepare = (ids: Snowflake[]) => (() => void) | void;

function follow(
  userOf: (id: Snowflake) => Snowflake | null,
  prepareUsers: (userIds: Snowflake[]) => (() => void) | void,
  drawFor: (userId: Snowflake) => VNode | null,
  start: (draw: Draw, prepare: Prepare) => Decorator,
) {
  const drawn = new Map<Snowflake, Snowflake | null>();
  const slotsByUser = new Map<Snowflake, Set<Snowflake>>();
  const unresolved = new Set<Snowflake>();
  let userBySlot: Map<Snowflake, Snowflake | null> | null = null;
  const remove = (id: Snowflake) => {
    const prev = drawn.get(id);
    if (prev === undefined) return;
    drawn.delete(id);
    if (prev === null) {
      unresolved.delete(id);
    } else {
      const slots = slotsByUser.get(prev);
      if (slots) {
        slots.delete(id);
        if (slots.size === 0) slotsByUser.delete(prev);
      }
    }
  };
  const prepare: Prepare = (ids) => {
    const nextUserBySlot = new Map<Snowflake, Snowflake | null>();
    const uniqueUsers = new Set<Snowflake>();
    for (const id of ids) {
      const userId = userOf(id);
      nextUserBySlot.set(id, userId);
      if (userId !== null) uniqueUsers.add(userId);
    }
    const cleanupUsers = prepareUsers([...uniqueUsers]);
    userBySlot = nextUserBySlot;
    return () => {
      userBySlot = null;
      nextUserBySlot.clear();
      cleanupUsers?.();
    };
  };
  const decorator = start((id) => {
    const userId = userBySlot?.has(id) ? userBySlot.get(id)! : userOf(id);
    remove(id);
    drawn.set(id, userId);
    if (userId === null) {
      unresolved.add(id);
    } else {
      let slots = slotsByUser.get(userId);
      if (!slots) {
        slots = new Set();
        slotsByUser.set(userId, slots);
      }
      slots.add(id);
    }
    if (drawn.size > MAX_DRAWN) remove(drawn.keys().next().value!);
    return userId === null ? null : drawFor(userId);
  }, prepare);
  return {
    usersChanged(users: Set<Snowflake>) {
      const ids: Snowflake[] = [];
      for (const userId of users) {
        const slots = slotsByUser.get(userId);
        if (slots) {
          for (const id of slots) ids.push(id);
        }
      }
      if (ids.length > 0) decorator.refresh(ids);
    },
    becameKnown(ids: Set<Snowflake>) {
      if (unresolved.size === 0 || ids.size === 0) return;
      const matched: Snowflake[] = [];
      if (unresolved.size <= ids.size) {
        for (const id of unresolved) {
          if (ids.has(id)) matched.push(id);
        }
      } else {
        for (const id of ids) {
          if (unresolved.has(id)) matched.push(id);
        }
      }
      if (matched.length > 0) decorator.refresh(matched);
    },
    stop() {
      drawn.clear();
      slotsByUser.clear();
      unresolved.clear();
      decorator.stop();
    },
  };
}

export default definePlugin({
  id: "platform-indicators",
  name: "PlatformIndicators",
  version: "2.2.1",
  description: "Shows whether people are on their computer, phone, browser, console or VR headset.",
  authors: ["Sunrise"],
  permissions: ["STORE_READ", "UI_SLOTS"],
  settings,

  start(ctx) {
    const icons = new Map(DEVICES.map(({ icon, svg }) => [icon, ctx.gui.registerSvgIcon(icon, svg)]));
    const besideName = (place: Place) => {
      let activeBatch: BatchData | null = null;
      return follow(
        (id) => place.userOf(ctx, id),
        (uniqueUserIds) => {
          const presenceByUser = new Map<Snowflake, PresenceRecord>();
          const userById = new Map<Snowflake, UserRecord>();
          if (uniqueUserIds.length > 0) {
            for (const presence of ctx.store.listPresences(uniqueUserIds)) {
              presenceByUser.set(String(presence.user_id), presence);
            }
            const presentUserIds = [...presenceByUser.keys()];
            for (let i = 0; i < presentUserIds.length; i += MAX_BATCH_USERS) {
              for (const user of ctx.store.getUsers(presentUserIds.slice(i, i + MAX_BATCH_USERS))) {
                userById.set(String(user.id), user);
              }
            }
          }
          activeBatch = { presenceByUser, userById };
          return () => {
            presenceByUser.clear();
            userById.clear();
            activeBatch = null;
          };
        },
        (userId) => draw(ctx, icons, userId, place, activeBatch),
        (drawOn, prepare) => ctx.gui.decorate(place.prefix, drawOn, { beside: place.beside, prepare }),
      );
    };
    const places = new Map<Place, ReturnType<typeof follow>>();
    const show = (place: Place, isShown: boolean) => {
      if (isShown && !places.has(place)) places.set(place, besideName(place));
      if (!isShown) {
        places.get(place)?.stop();
        places.delete(place);
      }
    };
    const update = () => {
      for (const place of PLACES) show(place, !place.isInChat || settings.store.showInChat);
    };
    update();

    const cleanups = [
      settings.onChange(update),
      ctx.store.onPresences((userIds) => {
        const users = new Set(userIds);
        for (const place of places.values()) place.usersChanged(users);
      }),
      ctx.messages.onLoaded((messages) => {
        if (messages.length === 0) return;
        let ids: Set<Snowflake> | null = null;
        for (const [place, followed] of places) {
          if (!place.isMessageKeyed) continue;
          ids ??= new Set(messages.map((message) => message.id));
          followed.becameKnown(ids);
        }
      }),
      () => places.forEach((place) => place.stop()),
    ];
    return () => cleanups.forEach((cleanup) => cleanup());
  },
});
