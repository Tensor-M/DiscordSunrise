import type { MenuItemLook, MenuTarget, MenuType, RawContextMenu, UiEvent } from "@sunrise/sdk";

export interface MockMenuItem extends MenuItemLook {
  item_id: string;
  plugin_id: string;
  menus: MenuType[];
  handler_id: number;
  filter?: ((targetJson: string) => unknown) | null;
}

export function menuTarget(menu: MenuType, ids: Partial<MenuTarget> = {}): MenuTarget {
  return { menu, messageId: null, channelId: null, userId: null, guildId: null, ...ids };
}

export function createMockContextMenu(send: (handlerId: number, eventJson: string) => void) {
  const state = { items: [] as MockMenuItem[], canAdd: true };
  const raw: RawContextMenu = {
    canAddContextMenuItem: () => state.canAdd,
    addContextMenuItem(itemJson, filter) {
      const item: MockMenuItem = { ...JSON.parse(itemJson), filter };
      state.items = [...state.items.filter((it) => it.item_id !== item.item_id), item];
    },
    removeContextMenuItem: (itemId) => void (state.items = state.items.filter((it) => it.item_id !== itemId)),
  };
  const open = (target: MenuTarget) =>
    state.items.flatMap((item) => {
      if (!item.menus.includes(target.menu)) return [];
      const look = item.filter ? item.filter(JSON.stringify(target)) : true;
      return look ? [{ ...item, ...(typeof look === "object" ? look : {}) }] : [];
    });
  return {
    raw,
    state,
    open,
    press(target: MenuTarget, label: string) {
      const event: UiEvent = { MenuClick: target };
      for (const item of open(target)) if (item.label === label) send(item.handler_id, JSON.stringify(event));
    },
    clear: () => void (state.items = []),
  };
}
