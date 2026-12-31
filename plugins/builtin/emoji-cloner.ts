import {
  definePlugin,
  ui,
  type AddedExpression,
  type ClickedExpression,
  type ExpressionServer,
  type SunriseClient,
  type VNode,
} from "@sunrise/sdk";

const MODAL_ID = "clone-expression";
const PREVIEW_SIZE = 96;
const ICON_SIZE = 32;
const SEARCH_FROM = 8;
const LIST_HEIGHT = 232;
const MAX_NAME = { emoji: 32, sticker: 30 };

const LIMIT_REACHED: Record<number, string> = {
  30008: "This server has no free emoji slots.",
  30018: "This server has no free slots for animated emojis.",
  30039: "This server has no free sticker slots.",
  50013: "Discord does not let you add this to that server.",
};

interface DialogServer extends ExpressionServer {
  lowerName: string;
  initials: string;
}

interface Dialog {
  expression: ClickedExpression;
  name: string;
  picture: string | null;
  isLoading: boolean;
  servers: DialogServer[];
  serversById: Map<string, DialogServer>;
  filteredServers: DialogServer[];
  serverId: string | null;
  search: string;
  isAdding: boolean;
  error: string | null;
}

let active = false;
let dialog: Dialog | null = null;
let stopLoad: (() => void) | null = null;
let stopIcons: (() => void) | null = null;
const pendingAdds = new Set<() => void>();

export function cleanName(kind: ClickedExpression["kind"], name: string): string {
  const cleaned = kind === "emoji" ? name.trim().replace(/[^A-Za-z0-9_]+/g, "_") : name.trim();
  return cleaned.slice(0, MAX_NAME[kind]);
}

export function initials(name: string): string {
  const words = name.replace(/'s /g, " ").split(/\s+/).filter(Boolean);
  return words.map((word) => [...word][0]).slice(0, 3).join("");
}

export function whyNot(added: AddedExpression): string {
  if (added.ok) return "";
  const known = LIMIT_REACHED[added.code ?? 0];
  if (known) return known;
  return added.message ? `Discord says: ${added.message}` : "Discord could not add it. Try again.";
}

function title({ expression }: Dialog): string {
  return expression.kind === "emoji" ? "Clone Emoji" : "Clone Sticker";
}

function problem(open: Dialog): string | null {
  const { kind, format } = open.expression;
  if (format === "lottie") return "Discord's own animated stickers cannot be added to servers.";
  if (!open.isLoading && !open.picture) return `This ${kind} could not be loaded.`;
  if (!open.servers.length) return `You cannot add ${kind}s to any of your servers.`;
  return null;
}

function canAdd(open: Dialog): boolean {
  const hasName = cleanName(open.expression.kind, open.name).length >= 2;
  return Boolean(open.picture && open.serverId && hasName && !open.isAdding);
}

function preview(open: Dialog): VNode {
  const content = open.picture
    ? ui.image(open.picture, PREVIEW_SIZE, PREVIEW_SIZE)
    : open.isLoading
      ? ui.spinner({ size: 24 })
      : ui.icon("ImageWarning", { style: { width: 32, fg: "icon_muted" } });
  return ui.row(
    {
      style: {
        width: 128,
        height: 128,
        flexShrink: 0,
        radius: 8,
        bg: "bg.secondary",
        alignItems: "center",
        justifyContent: "center",
      },
    },
    content,
  );
}

function label(text: string): VNode {
  return ui.text(text, { style: { fontSize: 14, fontWeight: 600, fg: "text_strong" } });
}

function serverRow(ctx: SunriseClient, open: Dialog, server: DialogServer): VNode {
  const isPicked = server.id === open.serverId;
  const icon = server.icon
    ? ui.image(server.icon, ICON_SIZE, ICON_SIZE, { style: { radius: 8 } })
    : ui.row(
        {
          style: {
            width: ICON_SIZE,
            height: ICON_SIZE,
            flexShrink: 0,
            radius: 8,
            bg: "bg.tertiary",
            alignItems: "center",
            justifyContent: "center",
          },
        },
        ui.text(server.initials, { style: { fontSize: 11, fontWeight: 600 } }),
      );
  return ui.row(
    {
      key: `server-${server.id}`,
      style: {
        gap: 12,
        padding: [6, 8],
        radius: 8,
        flexShrink: 0,
        alignItems: "center",
        bg: isPicked ? "background_mod_strong" : undefined,
        hover: { bg: isPicked ? "background_mod_strong" : "background_mod_subtle" },
      },
      onClick: () => change(ctx, open, { serverId: server.id, error: null }),
    },
    icon,
    ui.text(server.name, {
      style: { flexGrow: 1, minWidth: 0, fontSize: 16, fg: "text_strong", overflow: "ellipsis" },
    }),
    isPicked ? ui.icon("CheckmarkLarge", { style: { width: 20, fg: "brand.primary" } }) : null,
  );
}

function found(servers: DialogServer[], search: string): DialogServer[] {
  const wanted = search.trim().toLowerCase();
  if (!wanted) return servers;
  return servers.filter((server) => server.lowerName.includes(wanted));
}

function serverList(ctx: SunriseClient, open: Dialog): VNode {
  const shown = open.filteredServers;
  const isLong = open.servers.length > SEARCH_FROM;
  return ui.column(
    { style: { gap: 8 } },
    label("Server"),
    isLong
      ? ui.textInput({
          key: "search",
          value: open.search,
          placeholder: "Search servers",
          onChange: (event) => {
            if (typeof event !== "object" || !("Input" in event)) return;
            const search = event.Input;
            const filteredServers = found(open.servers, search);
            const isShown = open.serverId !== null && filteredServers.some(({ id }) => id === open.serverId);
            change(ctx, open, { search, filteredServers, serverId: isShown ? open.serverId : null });
          },
        })
      : null,
    ui.scrollView(
      {
        key: "servers",
        // The dialog keeps its size while a search makes the list shorter.
        style: { direction: "Column", gap: 2, maxHeight: LIST_HEIGHT, height: isLong ? LIST_HEIGHT : undefined },
      },
      ...(shown.length
        ? shown.map((server) => serverRow(ctx, open, server))
        : [ui.text("No server has this name.", { style: { fontSize: 14, fg: "text.muted" } })]),
    ),
  );
}

function body(ctx: SunriseClient, open: Dialog): VNode {
  const why = problem(open);
  return ui.column(
    { style: { gap: 16 } },
    ui.row(
      { style: { gap: 16, alignItems: "center" } },
      preview(open),
      ui.column(
        { style: { gap: 8, flexGrow: 1, minWidth: 0 } },
        label("Name"),
        ui.textInput({
          key: "name",
          value: open.name,
          placeholder: `Name of the ${open.expression.kind}`,
          onChange: (event) => {
            if (typeof event === "object" && "Input" in event) change(ctx, open, { name: event.Input, error: null });
          },
        }),
      ),
    ),
    why ? ui.text(why, { style: { fontSize: 14, fg: "text.muted" } }) : serverList(ctx, open),
    open.error ? ui.text(open.error, { style: { fontSize: 14, fg: "text.danger" } }) : null,
  );
}

function show(ctx: SunriseClient, open: Dialog): void {
  ctx.gui.openModal({
    id: MODAL_ID,
    title: title(open),
    subtitle: "Pick the server to add it to.",
    size: "sm",
    body: body(ctx, open),
    footer: ui.row(
      { style: { gap: 8 } },
      ui.button({
        label: "Cancel",
        variant: "secondary",
        onClick: () => {
          if (active && dialog === open) close(ctx);
        },
      }),
      ui.button({
        key: "add",
        label: open.isAdding ? "Adding…" : "Add to Server",
        variant: "primary",
        disabled: !canAdd(open),
        onClick: () => add(ctx, open),
      }),
    ),
    onClose: forget,
  });
}

function change(ctx: SunriseClient, open: Dialog, changes: Partial<Dialog>): void {
  if (!active || dialog !== open) return;
  Object.assign(open, changes);
  show(ctx, open);
}

function forget(): void {
  dialog = null;
  stopLoad?.();
  stopLoad = null;
  stopIcons?.();
  stopIcons = null;
}

function cancelPendingAdds(): void {
  for (const cancel of pendingAdds) cancel();
  pendingAdds.clear();
}

function close(ctx: SunriseClient): void {
  forget();
  ctx.gui.closeModal(MODAL_ID);
}

function add(ctx: SunriseClient, open: Dialog): void {
  if (!active || dialog !== open) return;
  const server = open.servers.find(({ id }) => id === open.serverId);
  if (!server || !canAdd(open)) return;
  const { expression } = open;
  const name = cleanName(expression.kind, open.name);
  try {
    let settled = false;
    let cancelAdd: (() => void) | null = null;
    cancelAdd = ctx.expressions.add({ serverId: server.id, expression, name }, (added) => {
      settled = true;
      if (cancelAdd) pendingAdds.delete(cancelAdd);
      if (!active) return;
      if (added.ok) {
        const what = expression.kind === "emoji" ? `:${name}:` : name;
        ctx.notices.success(`Added ${what} to ${server.name}`);
        if (dialog === open) close(ctx);
      } else if (dialog === open) {
        change(ctx, open, { isAdding: false, error: whyNot(added) });
      } else {
        ctx.notices.error(whyNot(added));
      }
    });
    if (!settled) {
      pendingAdds.add(cancelAdd);
      change(ctx, open, { name, isAdding: true, error: null });
    }
  } catch (error) {
    ctx.log("error", String(error));
    change(ctx, open, { error: whyNot({ ok: false }) });
  }
}

function open(ctx: SunriseClient, expression: ClickedExpression): void {
  if (!active) return;
  forget();
  const canLoad = expression.format !== "lottie";
  const servers: DialogServer[] = ctx.expressions.servers().map((server) => ({
    ...server,
    lowerName: server.name.toLowerCase(),
    initials: initials(server.name),
  }));
  const serversById = new Map(servers.map((server) => [server.id, server]));
  const opened: Dialog = {
    expression,
    name: expression.name ?? "",
    picture: null,
    isLoading: canLoad,
    servers,
    serversById,
    filteredServers: servers,
    serverId: null,
    search: "",
    isAdding: false,
    error: null,
  };
  if (opened.servers.length === 1) opened.serverId = opened.servers[0].id;
  dialog = opened;
  show(ctx, opened);
  if (!canLoad) return;
  let loadSettled = false;
  const cancelLoad = ctx.expressions.load(expression, ({ picture, name }) => {
    loadSettled = true;
    stopLoad = null;
    if (!active || dialog !== opened) return;
    const known = opened.name || cleanName(expression.kind, name ?? expression.kind);
    change(ctx, opened, { picture, name: known, isLoading: false });
  });
  if (!loadSettled && dialog === opened) stopLoad = cancelLoad;
  stopIcons = ctx.expressions.loadServerIcons(() => {
    if (!active || dialog !== opened) return;
    const updated = new Set<string>();
    for (const { id, icon } of ctx.expressions.servers()) {
      const server = opened.serversById.get(id);
      if (!icon || !server || server.icon === icon) continue;
      server.icon = icon;
      updated.add(id);
    }
    if (!updated.size || problem(opened)) return;
    if (opened.filteredServers.some((server) => updated.has(server.id))) show(ctx, opened);
  });
}

export default definePlugin({
  id: "emoji-cloner",
  name: "EmojiCloner",
  version: "1.0.1",
  description: "Right-click an emoji or sticker to add it to one of your servers.",
  authors: ["Sunrise"],
  permissions: ["ADD_EXPRESSIONS", "UI_SLOTS"],

  start(ctx) {
    forget();
    cancelPendingAdds();
    active = true;
    let removeItem: (() => void) | null = null;
    try {
      removeItem = ctx.expressions.addMenuItem({
        emojiLabel: "Clone Emoji",
        stickerLabel: "Clone Sticker",
        onClick: (clicked) => open(ctx, clicked),
      });
    } catch (error) {
      active = false;
      ctx.log("warn", `EmojiCloner could not register menu item: ${String(error)}`);
    }
    return () => {
      active = false;
      removeItem?.();
      removeItem = null;
      cancelPendingAdds();
      if (dialog) close(ctx);
      else forget();
    };
  },
});
