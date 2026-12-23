import {
  OptionType,
  definePlugin,
  definePluginSettings,
  ui,
  type Decorator,
  type PresenceRecord,
  type Snowflake,
  type SunriseClient,
  type VNode,
} from "@sunrise/sdk";

export const settings = definePluginSettings({
  where: {
    type: OptionType.SELECT,
    title: "Where to show the device",
    description: "On avatars, it takes the place of the dot that shows whether someone is online.",
    default: "avatar",
    options: [
      { label: "On the avatar", value: "avatar", default: true },
      { label: "Next to the name", value: "name" },
      { label: "Both", value: "both" },
    ],
  },
  showInChat: {
    type: OptionType.BOOLEAN,
    title: "Show in chat",
    description: "Next to the name above a message, because avatars in chat have no dot.",
    default: true,
  },
});

type DeviceField = "desktop_status" | "web_status" | "mobile_status" | "embedded_status" | "vr_status";

const svg = (path: string, size = 24) =>
  `<svg xmlns="http://www.w3.org/2000/svg" fill="none" viewBox="0 0 ${size} ${size}" width="${size}" height="${size}"><path fill="#000" fill-rule="evenodd" d="${path}" clip-rule="evenodd"/></svg>`;

interface Device {
  field: DeviceField;
  name: string;
  icon: string;
  svg: string;
  /** For the dot on an avatar. Most of them are 12 pixels wide, and so is this. */
  dotSvg: string;
}

export const DEVICES: Device[] = [
  {
    field: "desktop_status",
    name: "Desktop",
    icon: "device-desktop",
    svg: svg(
      "M5 3a3 3 0 0 0-3 3v8a3 3 0 0 0 3 3h5v2H8a1 1 0 1 0 0 2h8a1 1 0 1 0 0-2h-2v-2h5a3 3 0 0 0 3-3V6a3 3 0 0 0-3-3H5Z",
    ),
    dotSvg: svg("M1.5 1A1.5 1.5 0 0 0 0 2.5v5A1.5 1.5 0 0 0 1.5 9h9A1.5 1.5 0 0 0 12 7.5v-5A1.5 1.5 0 0 0 10.5 1h-9ZM3 10v1h6v-1H3Z", 12),
  },
  {
    field: "web_status",
    name: "Browser",
    icon: "device-browser",
    svg: svg(
      "M5 3a3 3 0 0 0-3 3v12a3 3 0 0 0 3 3h14a3 3 0 0 0 3-3V6a3 3 0 0 0-3-3H5Zm15 7H4v8a1 1 0 0 0 1 1h14a1 1 0 0 0 1-1v-8ZM6.5 8a1.25 1.25 0 1 0 0-2.5 1.25 1.25 0 0 0 0 2.5Zm5.25-1.25a1.25 1.25 0 1 1-2.5 0 1.25 1.25 0 0 1 2.5 0Z",
    ),
    dotSvg: svg("M2.5 1A1.5 1.5 0 0 0 1 2.5v7A1.5 1.5 0 0 0 2.5 11h7A1.5 1.5 0 0 0 11 9.5v-7A1.5 1.5 0 0 0 9.5 1h-7ZM3 5h6v4H3V5Z", 12),
  },
  {
    field: "mobile_status",
    name: "Phone",
    icon: "device-phone",
    svg: svg(
      "M8 1a3 3 0 0 0-3 3v16a3 3 0 0 0 3 3h8a3 3 0 0 0 3-3V4a3 3 0 0 0-3-3H8Zm5.5 18.5a1.5 1.5 0 1 1-3 0 1.5 1.5 0 0 1 3 0Z",
    ),
    dotSvg: svg("M4.5 0A1.5 1.5 0 0 0 3 1.5v9A1.5 1.5 0 0 0 4.5 12h3A1.5 1.5 0 0 0 9 10.5v-9A1.5 1.5 0 0 0 7.5 0h-3ZM5 10h2v1H5v-1Z", 12),
  },
  {
    field: "embedded_status",
    name: "Console",
    icon: "device-console",
    svg: svg(
      "M7.5 5A5.5 5.5 0 0 0 2 10.5V16a3 3 0 0 0 5.4 1.8L9.5 15h5l2.1 2.8A3 3 0 0 0 22 16v-5.5A5.5 5.5 0 0 0 16.5 5h-9ZM8 7.5a1 1 0 0 1 1 1v.5h.5a1 1 0 1 1 0 2H9v.5a1 1 0 1 1-2 0V11h-.5a1 1 0 1 1 0-2H7v-.5a1 1 0 0 1 1-1ZM17.5 10a1.5 1.5 0 1 1-3 0 1.5 1.5 0 0 1 3 0Z",
    ),
    dotSvg: svg("M3 2a3 3 0 0 0-3 3v3.5a1.5 1.5 0 0 0 2.85.67L4 8h4l1.15 1.17A1.5 1.5 0 0 0 12 8.5V5a3 3 0 0 0-3-3H3Zm0 2h1v1h1v1H4v1H3V6H2V5h1V4Zm5 1h2v1H8V5Z", 12),
  },
  {
    field: "vr_status",
    name: "VR headset",
    icon: "device-vr",
    svg: svg(
      "M5 6a3 3 0 0 0-3 3v6a3 3 0 0 0 3 3h2.7a3 3 0 0 0 2.3-1.08l1.23-1.48a1 1 0 0 1 1.54 0L14 16.92A3 3 0 0 0 16.3 18H19a3 3 0 0 0 3-3V9a3 3 0 0 0-3-3H5Zm4.5 5.5a2 2 0 1 1-4 0 2 2 0 0 1 4 0Zm9 0a2 2 0 1 1-4 0 2 2 0 0 1 4 0Z",
    ),
    dotSvg: svg("M1.5 3A1.5 1.5 0 0 0 0 4.5v4A1.5 1.5 0 0 0 1.5 10h2a1.5 1.5 0 0 0 1.06-.44L6 8.12l1.44 1.44A1.5 1.5 0 0 0 8.5 10h2A1.5 1.5 0 0 0 12 8.5v-4A1.5 1.5 0 0 0 10.5 3h-9Z", 12),
  },
];

/** `dot` is the color that Discord gives the dot on an avatar. */
const STATUSES: Record<string, { name: string; color: string; dot: string }> = {
  online: { name: "Online", color: "icon-status-online", dot: "#45a366" },
  idle: { name: "Idle", color: "icon-status-idle", dot: "#ffc04e" },
  dnd: { name: "Do Not Disturb", color: "icon-status-dnd", dot: "#da3e44" },
};
/** Where several devices are possible, the first of these is shown. */
const BY_ACTIVITY = ["online", "idle", "dnd"];
const BY_DEVICE: DeviceField[] = ["desktop_status", "mobile_status", "web_status", "embedded_status", "vr_status"];
const STREAMING = 1;
/** Discord's own color for it, which is not in the theme. */
const STREAMING_COLOR = "#9147ff";

const DIRECT_MESSAGE = 1;
const ICON_SIZE = 14;
/** As many as Sunrise remembers drawings for. */
const MAX_DRAWN = 2048;

interface Place {
  isInChat?: boolean;
  prefix: string;
  /** Where Discord leaves no room between a name and what comes after it. */
  space: number;
  /** As high as the line it is in, where Discord does not center it. */
  height?: number;
  beside?: "name";
  userOf(ctx: SunriseClient, id: Snowflake): Snowflake | null;
}

const PLACES: Place[] = [
  { prefix: "member-row-", space: 0, beside: "name", userOf: (_, id) => id },
  { isInChat: true, prefix: "message-header-", space: 0, height: 22, beside: "name", userOf: authorOf },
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
  field: DeviceField;
  status: string;
  icon: string;
  tooltip: string;
  color: string;
  dot: string;
}

export function devicesOf(presence: PresenceRecord): ShownDevice[] {
  const isStreaming = presence.activities.some((activity) => activity.activity_type === STREAMING);
  return DEVICES.flatMap(({ field, name, icon }) => {
    const status = presence[field] ?? "";
    const known = STATUSES[status];
    if (!known) return [];
    return {
      field,
      status,
      icon,
      tooltip: `${name}: ${known.name}${isStreaming ? " (streaming)" : ""}`,
      color: isStreaming ? STREAMING_COLOR : known.color,
      dot: isStreaming ? STREAMING_COLOR : known.dot,
    };
  });
}

function shownDevices(ctx: SunriseClient, userId: Snowflake): ShownDevice[] {
  const presence = ctx.store.getPresence(userId);
  return presence && !ctx.store.getUser(userId)?.bot ? devicesOf(presence) : [];
}

/** The device that someone is most likely looking at. */
function mainDevice(devices: ShownDevice[]): ShownDevice | undefined {
  const rank = ({ status, field }: ShownDevice) =>
    BY_ACTIVITY.indexOf(status) * BY_DEVICE.length + BY_DEVICE.indexOf(field);
  return [...devices].sort((a, b) => rank(a) - rank(b))[0];
}

function draw(ctx: SunriseClient, icons: Map<string, string>, userId: Snowflake, { space, height }: Place): VNode | null {
  const devices = shownDevices(ctx, userId);
  if (devices.length === 0) return null;
  return ui.row(
    { classes: ["platform-indicators"], style: { gap: 2, alignItems: "center", height, margin: { top: 0, right: 0, bottom: 0, left: space } } },
    ...devices.map(({ icon, tooltip, color }) =>
      ui.row({ tooltip }, ui.icon(icons.get(icon)!, { style: { width: ICON_SIZE, fg: color } })),
    ),
  );
}

function drawDot(ctx: SunriseClient, icons: Map<string, string>, userId: Snowflake): VNode | null {
  const devices = shownDevices(ctx, userId);
  const main = mainDevice(devices);
  if (!main) return null;
  const tooltip = devices.map((device) => device.tooltip).join(", ");
  return ui.row({ tooltip }, ui.icon(icons.get(`${main.icon}-dot`)!, { style: { fg: main.dot } }));
}

type Draw = (id: Snowflake) => VNode | null;

/** Draws in one place. `usersChanged` and `becameKnown` say what may look different now. */
function follow(
  userOf: (id: Snowflake) => Snowflake | null,
  drawFor: (userId: Snowflake) => VNode | null,
  start: (draw: Draw) => Decorator,
) {
  /** Whose icons are on what. `null` if that is not known yet. */
  const drawn = new Map<Snowflake, Snowflake | null>();
  const decorator = start((id) => {
    const userId = userOf(id);
    drawn.delete(id);
    drawn.set(id, userId);
    if (drawn.size > MAX_DRAWN) drawn.delete(drawn.keys().next().value!);
    return userId === null ? null : drawFor(userId);
  });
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
  version: "2.1.0",
  description: "Shows whether people are on their computer, phone, browser, console or VR headset.",
  authors: ["Sunrise"],
  permissions: ["STORE_READ", "UI_SLOTS"],
  settings,

  start(ctx) {
    const icons = new Map(
      DEVICES.flatMap(({ icon, svg, dotSvg }) => [
        [icon, ctx.gui.registerSvgIcon(icon, svg)] as const,
        [`${icon}-dot`, ctx.gui.registerSvgIcon(`${icon}-dot`, dotSvg)] as const,
      ]),
    );
    const besideName = (place: Place) => () =>
      follow(
        (id) => place.userOf(ctx, id),
        (userId) => draw(ctx, icons, userId, place),
        (drawOn) => ctx.gui.decorate(place.prefix, drawOn, { beside: place.beside }),
      );
    const onAvatars = () =>
      follow(
        (id) => (ctx.store.getChannel(id) ? recipientOf(ctx, id) : id),
        (userId) => drawDot(ctx, icons, userId),
        (drawOn) => ctx.gui.replaceStatusDots(drawOn),
      );

    const places = new Map<unknown, ReturnType<typeof follow>>();
    const show = (place: unknown, isShown: boolean, start: () => ReturnType<typeof follow>) => {
      if (isShown && !places.has(place)) places.set(place, start());
      if (!isShown) {
        places.get(place)?.stop();
        places.delete(place);
      }
    };
    const update = () => {
      const { where, showInChat } = settings.store;
      const isOnAvatars = where !== "name" && ctx.gui.canReplaceStatusDots();
      const isBesideNames = where !== "avatar" || !isOnAvatars;
      show("avatars", isOnAvatars, onAvatars);
      for (const place of PLACES) show(place, place.isInChat ? showInChat : isBesideNames, besideName(place));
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
