import type { HandlerId, TitleBarButtonSpec, UiEvent } from "../types.ts";

export interface TitleBarButtonOptions {
  id: string;
  icon: string | number;
  activeIcon?: string | number | null;
  active?: boolean;
  danger?: boolean;
  tooltip: string;
  onClick?: HandlerId | ((event: UiEvent) => void);
  onClickOutside?: (() => void) | null;
}

export interface TitleBarClient {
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
  unbindClick?(handlerId: HandlerId | null | undefined): void;
  setIcon(icon: string | number | null | undefined, isActiveIcon: boolean, button: TitleBarButtonSpec): void;
}

export function createTitleBar(raw: () => RawTitleBar | undefined, tools: TitleBarTools): TitleBarClient {
  const mounted = new Map<string, TitleBarButtonSpec>();

  const apply = (button: TitleBarButtonSpec, opts: Partial<TitleBarButtonOptions>) => {
    if (opts.tooltip !== undefined) button.tooltip = opts.tooltip;
    if (opts.active !== undefined) button.active = opts.active;
    if (opts.danger !== undefined) button.danger = opts.danger;
    if (opts.onClick !== undefined) {
      tools.unbindClick?.(button.handler_id);
      button.handler_id = tools.bindClick(opts.onClick);
    }
    if (opts.onClickOutside !== undefined) {
      tools.unbindClick?.(button.outside_handler_id);
      button.outside_handler_id = opts.onClickOutside && tools.bindClick(opts.onClickOutside);
    }
    tools.setIcon(opts.icon, false, button);
    tools.setIcon(opts.activeIcon, true, button);
    mounted.set(button.button_id, button);
    raw()?.addTitleBarButton(JSON.stringify(button));
  };

  const unmount = (buttonId: string) => {
    const prev = mounted.get(buttonId);
    mounted.delete(buttonId);
    if (prev) {
      tools.unbindClick?.(prev.handler_id);
      tools.unbindClick?.(prev.outside_handler_id);
    }
    raw()?.removeTitleBarButton(buttonId);
  };

  return {
    mountTitleBarButton(opts) {
      const prev = mounted.get(opts.id);
      if (prev) {
        tools.unbindClick?.(prev.handler_id);
        tools.unbindClick?.(prev.outside_handler_id);
      }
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
