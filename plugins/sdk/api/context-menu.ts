import { parseJsonOrNull } from "../json.ts";
import type { HandlerId, Snowflake, UiEvent } from "../types.ts";

export type MenuType = "message" | "user" | "channel" | "guild";

export interface MenuTarget {
  menu: MenuType;
  messageId: Snowflake | null;
  channelId: Snowflake | null;
  userId: Snowflake | null;
  guildId: Snowflake | null;
}

export interface MenuItemLook {
  label: string;
  icon?: string;
  danger?: boolean;
  disabled?: boolean;
}

export interface ContextMenuItemOptions extends MenuItemLook {
  id: string;
  menus?: MenuType[];
  show?: (target: MenuTarget) => boolean | Partial<MenuItemLook> | null | undefined;
  onClick: (target: MenuTarget) => void;
}

export interface ContextMenuClient {
  addContextMenuItem(options: ContextMenuItemOptions): () => void;
  canAddContextMenuItem(menu: MenuType): boolean;
}

export interface RawContextMenu {
  addContextMenuItem(itemJson: string, filter?: ((targetJson: string) => unknown) | null): void;
  canAddContextMenuItem?(menu: MenuType): boolean;
  removeContextMenuItem?(itemId: string): void;
}

interface ContextMenuHost {
  raw(): RawContextMenu | undefined;
  pluginId(): string;
  bind(run: (event: UiEvent) => void): HandlerId;
  drawn(): { set(name: string, ids: HandlerId[]): void; drop(name: string): void };
  release?(ids: Iterable<HandlerId | null>): void;
}

const activeByRaw = new WeakMap<RawContextMenu, Map<string, symbol>>();

export function createContextMenu(host: ContextMenuHost): ContextMenuClient {
  const fallbackActive = new Map<string, symbol>();
  const activeFor = (raw: RawContextMenu | undefined) => {
    if (!raw) return fallbackActive;
    let active = activeByRaw.get(raw);
    if (!active) activeByRaw.set(raw, (active = new Map()));
    return active;
  };
  return {
    canAddContextMenuItem: (menu) => Boolean(host.raw()?.canAddContextMenuItem?.(menu)),
    addContextMenuItem({ id, menus = ["message"], label, icon, danger, disabled, show, onClick }) {
      const raw = host.raw();
      const drawn = host.drawn();
      const active = activeFor(raw);
      let isStopped = false;
      const handlerId = host.bind((event) => {
        if (isStopped) return;
        if (typeof event === "object" && "MenuClick" in event) onClick(event.MenuClick);
      });
      const item = {
        item_id: id,
        plugin_id: host.pluginId(),
        menus,
        label,
        icon: icon ?? null,
        danger: Boolean(danger),
        disabled: Boolean(disabled),
        handler_id: handlerId,
      };
      const filter =
        show &&
        ((json: string) => {
          if (isStopped) return false;
          const target = parseJsonOrNull<MenuTarget>(json);
          return target ? show(target) : false;
        });
      try {
        raw?.addContextMenuItem(JSON.stringify(item), filter);
      } catch (error) {
        isStopped = true;
        host.release?.([handlerId]);
        throw error;
      }
      const token = Symbol(id);
      active.set(id, token);
      drawn.set(id, [handlerId]);
      return () => {
        if (isStopped) return;
        isStopped = true;
        if (active.get(id) !== token) return;
        active.delete(id);
        raw?.removeContextMenuItem?.(id);
        drawn.drop(id);
      };
    },
  };
}
