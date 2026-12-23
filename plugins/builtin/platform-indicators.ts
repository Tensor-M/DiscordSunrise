import {
  OptionType,
  definePlugin,
  definePluginSettings,
  ui,
  type PresenceRecord,
  type Snowflake,
  type SunriseClient,
  type VNode,
} from "@sunrise/sdk";

export const settings = definePluginSettings({
  showInMemberList: {
    type: OptionType.BOOLEAN,
    title: "Show in the member list",
    description: "Next to the names on the right side of a server or group.",
    default: true,
  },
  showInChat: {
    type: OptionType.BOOLEAN,
    title: "Show in chat",
    description: "Next to the name above a message.",
    default: true,
  },
  showInDirectMessages: {
    type: OptionType.BOOLEAN,
    title: "Show in the list of direct messages",
    description: "Next to the names of the people you write with.",
    default: true,
  },
  showInProfiles: {
    type: OptionType.BOOLEAN,
    title: "Show in profiles",
    description: "Next to the name when you open someone's profile.",
    default: true,
  },
});

type DeviceField = "desktop_status" | "web_status" | "mobile_status" | "embedded_status" | "vr_status";

const svg = (path: string) =>
  `<svg xmlns="http://www.w3.org/2000/svg" fill="none" viewBox="0 0 24 24" width="24" height="24"><path fill="#000" fill-rule="evenodd" d="${path}" clip-rule="evenodd"/></svg>`;

export const DEVICES: { field: DeviceField; name: string; icon: string; svg: string }[] = [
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
/** Discord's own color for it, which is not in the theme. */
const STREAMING_COLOR = "#9147ff";

const DIRECT_MESSAGE = 1;
const ICON_SIZE = 14;
/** As many as Sunrise remembers drawings for. */
const MAX_DRAWN = 2048;

interface Place {
  setting: keyof typeof settings.store;
  prefix: string;
  /** Where Discord leaves no room between a name and what comes after it. */
  space: number;
  /** As high as the line it is in, where Discord does not center it. */
  height?: number;
  beside?: "name";
  userOf(ctx: SunriseClient, id: Snowflake): Snowflake | null;
}

const PLACES: Place[] = [
  { setting: "showInMemberList", prefix: "member-row-", space: 0, beside: "name", userOf: (_, id) => id },
  { setting: "showInChat", prefix: "message-header-", space: 0, height: 22, beside: "name", userOf: authorOf },
  { setting: "showInDirectMessages", prefix: "dm-name-box-", space: 4, userOf: recipientOf },
  { setting: "showInProfiles", prefix: "profile-card-", space: 4, beside: "name", userOf: (_, id) => id },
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

export function devicesOf(presence: PresenceRecord): { icon: string; tooltip: string; color: string }[] {
  const isStreaming = presence.activities.some((activity) => activity.activity_type === STREAMING);
  return DEVICES.flatMap(({ field, name, icon }) => {
    const status = STATUSES[presence[field] ?? ""];
    if (!status) return [];
    return {
      icon,
      tooltip: `${name}: ${status.name}${isStreaming ? " (streaming)" : ""}`,
      color: isStreaming ? STREAMING_COLOR : status.color,
    };
  });
}

function draw(ctx: SunriseClient, icons: Map<string, string>, userId: Snowflake, { space, height }: Place): VNode | null {
  const presence = ctx.store.getPresence(userId);
  if (!presence || ctx.store.getUser(userId)?.bot) return null;
  const devices = devicesOf(presence);
  if (devices.length === 0) return null;
  return ui.row(
    { classes: ["platform-indicators"], style: { gap: 2, alignItems: "center", height, margin: { top: 0, right: 0, bottom: 0, left: space } } },
    ...devices.map(({ icon, tooltip, color }) =>
      ui.row({ tooltip }, ui.icon(icons.get(icon)!, { style: { width: ICON_SIZE, fg: color } })),
    ),
  );
}

/** Draws in one place. `usersChanged` and `messagesLoaded` say what may look different now. */
function decorate(ctx: SunriseClient, icons: Map<string, string>, place: Place) {
  /** Whose icons are on what. `null` if that is not known yet. */
  const drawn = new Map<Snowflake, Snowflake | null>();
  const decorator = ctx.gui.decorate(
    place.prefix,
    (id) => {
      const userId = place.userOf(ctx, id);
      drawn.delete(id);
      drawn.set(id, userId);
      if (drawn.size > MAX_DRAWN) drawn.delete(drawn.keys().next().value!);
      return userId === null ? null : draw(ctx, icons, userId, place);
    },
    { beside: place.beside },
  );
  const refresh = (isOutdated: (userId: Snowflake | null, id: Snowflake) => boolean) => {
    const ids = [...drawn].filter(([id, userId]) => isOutdated(userId, id)).map(([id]) => id);
    if (ids.length > 0) decorator.refresh(ids);
  };
  return {
    usersChanged: (users: Set<Snowflake>) => refresh((userId) => userId !== null && users.has(userId)),
    becameKnown: (ids: Set<Snowflake>) => refresh((userId, id) => userId === null && ids.has(id)),
    stop: decorator.stop,
  };
}

export default definePlugin({
  id: "platform-indicators",
  name: "PlatformIndicators",
  version: "2.0.0",
  description: "Shows whether people are on their computer, phone, browser, console or VR headset.",
  authors: ["Sunrise"],
  permissions: ["STORE_READ", "UI_SLOTS"],
  settings,

  start(ctx) {
    const icons = new Map(DEVICES.map(({ icon, svg }) => [icon, ctx.gui.registerSvgIcon(icon, svg)]));
    const places = new Map<Place, ReturnType<typeof decorate>>();
    const update = () => {
      for (const place of PLACES) {
        const isShown = settings.store[place.setting];
        if (isShown && !places.has(place)) places.set(place, decorate(ctx, icons, place));
        if (!isShown) {
          places.get(place)?.stop();
          places.delete(place);
        }
      }
    };
    update();

    const cleanups = [
      settings.onChange(update),
      ctx.store.onPresences((userIds) => {
        const users = new Set(userIds);
        for (const place of places.values()) place.usersChanged(users);
      }),
      // A chat can be on screen before the store knows who wrote what.
      ctx.messages.onLoaded((messages) => {
        const ids = new Set(messages.map((message) => message.id));
        for (const place of places.values()) place.becameKnown(ids);
      }),
      () => places.forEach((place) => place.stop()),
    ];
    return () => cleanups.forEach((cleanup) => cleanup());
  },
});
