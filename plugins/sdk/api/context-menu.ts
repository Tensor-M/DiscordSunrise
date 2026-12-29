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
}

export function createContextMenu(host: ContextMenuHost): ContextMenuClient {
  return {
    canAddContextMenuItem: (menu) => Boolean(host.raw()?.canAddContextMenuItem?.(menu)),
    addContextMenuItem({ id, menus = ["message"], label, icon, danger, disabled, show, onClick }) {
      const handlerId = host.bind((event) => {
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
      const filter = show && ((json: string) => show(parseJsonOrNull<MenuTarget>(json)!));
      host.raw()?.addContextMenuItem(JSON.stringify(item), filter);
      host.drawn().set(id, [handlerId]);
      return () => {
        host.raw()?.removeContextMenuItem?.(id);
        host.drawn().drop(id);
      };
    },
  };
}
