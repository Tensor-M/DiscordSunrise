import type { HandlerId, TitleBarButtonSpec, UiEvent } from "../types.ts";

export interface TitleBarButtonOptions {
  id: string;
  /** One of Discord's icons ("icons/Inbox.svg") or your own from `registerSvgIcon`. */
  icon: string | number;
  activeIcon?: string | number | null;
  active?: boolean;
  /** Draws the icon in red. */
  danger?: boolean;
  tooltip: string;
  onClick?: HandlerId | ((event: UiEvent) => void);
  /** Runs when the user clicks anything else in Discord. */
  onClickOutside?: (() => void) | null;
}

export interface TitleBarClient {
  /** Puts a button on the left of Discord's own in the title bar. */
  mountTitleBarButton(opts: TitleBarButtonOptions): () => void;
  updateTitleBarButton(opts: Partial<TitleBarButtonOptions> & { id: string }): void;
  unmountTitleBarButton(buttonId: string): void;
}

export interface RawTitleBar {
  addTitleBarButton(buttonJson: string): void;
  removeTitleBarButton(buttonId: string): void;
}

interface TitleBarTools {
  pluginId(): string;
  bindClick(onClick?: TitleBarButtonOptions["onClick"]): HandlerId;
  setIcon(icon: string | number | null | undefined, isActiveIcon: boolean, button: TitleBarButtonSpec): void;
}

export function createTitleBar(raw: () => RawTitleBar | undefined, tools: TitleBarTools): TitleBarClient {
  const mounted = new Map<string, TitleBarButtonSpec>();

  const apply = (button: TitleBarButtonSpec, opts: Partial<TitleBarButtonOptions>) => {
    if (opts.tooltip !== undefined) button.tooltip = opts.tooltip;
    if (opts.active !== undefined) button.active = opts.active;
    if (opts.danger !== undefined) button.danger = opts.danger;
    if (opts.onClick !== undefined) button.handler_id = tools.bindClick(opts.onClick);
    if (opts.onClickOutside !== undefined) {
      button.outside_handler_id = opts.onClickOutside && tools.bindClick(opts.onClickOutside);
    }
    tools.setIcon(opts.icon, false, button);
    tools.setIcon(opts.activeIcon, true, button);
    mounted.set(button.button_id, button);
    raw()?.addTitleBarButton(JSON.stringify(button));
  };

  const unmount = (buttonId: string) => {
    mounted.delete(buttonId);
    raw()?.removeTitleBarButton(buttonId);
  };

  return {
    mountTitleBarButton(opts) {
      const button: TitleBarButtonSpec = {
        button_id: opts.id,
        plugin_id: tools.pluginId(),
        tooltip: opts.tooltip,
        icon_id: 0,
        active_icon_id: null,
        svg_asset_path: null,
        active_svg_asset_path: null,
        active: false,
        danger: false,
        handler_id: 0,
        outside_handler_id: null,
      };
      apply(button, opts);
      return () => unmount(opts.id);
    },
    updateTitleBarButton(opts) {
      const button = mounted.get(opts.id);
      if (button) apply({ ...button }, opts);
    },
    unmountTitleBarButton: unmount,
  };
}
