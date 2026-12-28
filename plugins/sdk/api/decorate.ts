import { parseJsonOrNull } from "../json.ts";
import type { HandlerId, NodeId, Snowflake, StyleProps, UiEvent, UiNode } from "../types.ts";
import { allocateHandlerId, normalizeStyle, type VNode, type VNodeStyle } from "../ui.ts";
import type { DrawnHandlers } from "./drawn-handlers.ts";

export interface Decorator {
  refresh(id?: Snowflake | Snowflake[]): void;
  stop(): void;
}

export type Drawing = VNode | { tree?: VNode | null; style?: VNodeStyle | null };

export interface DecorateOptions {
  beside?: "name";
  before?: string[];
  without?: string;
}

export interface MessageMenuItemOptions {
  label: string;
  icon?: string;
  onClick: (messageId: Snowflake) => void;
}

export interface MessageMenuItem {
  show(ids: Snowflake | Snowflake[]): void;
  hide(ids?: Snowflake | Snowflake[]): void;
  stop(): void;
}

export interface DecorateClient {
  decorate(prefix: string, draw: (id: Snowflake) => Drawing | null, options?: DecorateOptions): Decorator;
  replaceStatusDots(draw: (id: Snowflake) => VNode | null): Decorator;
  canReplaceStatusDots(): boolean;
  showMenuTranslate(onClick: (messageId: Snowflake, language: string | null) => void): (() => void) | null;
  addMessageMenuItem(options: MessageMenuItemOptions): MessageMenuItem | null;
}

export interface DrawnDecoration {
  id: Snowflake;
  root?: NodeId | null;
  nodes?: UiNode[];
  style?: StyleProps;
}

export interface RawDecorate {
  canReplaceStatusDots(): boolean;
  addDecorator(prefix: string, handlerId: HandlerId, beside?: string | null, placeJson?: string): void;
  setDecorations(handlerId: HandlerId, drawnJson: string): void;
  refreshDecorations(handlerId: HandlerId, idsJson?: string): void;
  removeDecorator(handlerId: HandlerId): void;
  canShowMenuTranslate?(): boolean;
  showMenuTranslate?(handlerId: HandlerId): void;
  hideMenuTranslate?(handlerId: HandlerId): void;
  canAddMessageMenuItem?(): boolean;
  addMessageMenuItem?(label: string, icon: string | null, handlerId: HandlerId): void;
  showMessageMenuItem?(handlerId: HandlerId, idsJson: string | null, isShown: boolean): void;
  removeMessageMenuItem?(handlerId: HandlerId): void;
}

interface DecorateHost {
  raw(): RawDecorate | undefined;
  onEvent(handlerId: HandlerId, handler: (event: UiEvent) => void): void;
  flatten(tree: VNode | null): { root: NodeId | null; nodes: UiNode[]; handlers: Map<HandlerId, unknown> };
  handlers(): DrawnHandlers;
  running(): Set<Decorator>;
  logError(message: string): void;
}

const STATUS_DOT = "avatar-status-";
const MAX_CLICKABLE_ROWS = 1100;

export function createDecorate(host: DecorateHost): DecorateClient {
  const client: DecorateClient = {
    replaceStatusDots: (draw) => client.decorate(STATUS_DOT, draw),
    canReplaceStatusDots: () => Boolean(host.raw()?.canReplaceStatusDots()),
    showMenuTranslate(onClick) {
      const raw = host.raw();
      if (!raw?.canShowMenuTranslate?.()) return null;
      const handlerId = allocateHandlerId();
      const running = host.running();
      const listener = host.handlers().drawings();
      host.onEvent(handlerId, (event) => {
        if (!running.has(item) || typeof event !== "object" || !("Submit" in event)) return;
        const clicked = parseJsonOrNull<{ id: Snowflake; language: string | null }>(event.Submit);
        if (clicked) onClick(clicked.id, clicked.language);
      });
      host.handlers().bound(handlerId);
      listener.set("menu", [handlerId]);
      try {
        raw.showMenuTranslate!(handlerId);
      } catch (error) {
        host.logError(error instanceof Error ? error.message : String(error));
        listener.dropAll();
        return null;
      }
      const item: Decorator = {
        refresh() {},
        stop() {
          running.delete(item);
          host.raw()?.hideMenuTranslate?.(handlerId);
          listener.dropAll();
        },
      };
      running.add(item);
      return item.stop;
    },
    addMessageMenuItem({ label, icon, onClick }) {
      const raw = host.raw();
      if (!raw?.canAddMessageMenuItem?.()) return null;
      const handlerId = allocateHandlerId();
      const running = host.running();
      const listener = host.handlers().drawings();
      host.onEvent(handlerId, (event) => {
        if (!running.has(item) || typeof event !== "object" || !("Submit" in event)) return;
        onClick(event.Submit);
      });
      host.handlers().bound(handlerId);
      listener.set("message-menu", [handlerId]);
      raw.addMessageMenuItem!(label, icon ?? null, handlerId);
      const idsJson = (ids: Snowflake | Snowflake[]) => JSON.stringify([ids].flat().map(String));
      const item: Decorator = {
        refresh() {},
        stop() {
          if (!running.delete(item)) return;
          host.raw()?.removeMessageMenuItem?.(handlerId);
          listener.dropAll();
        },
      };
      running.add(item);
      return {
        show: (ids) => void (running.has(item) && host.raw()?.showMessageMenuItem?.(handlerId, idsJson(ids), true)),
        hide: (ids) =>
          void (running.has(item) &&
            host.raw()?.showMessageMenuItem?.(handlerId, ids === undefined ? null : idsJson(ids), false)),
        stop: item.stop,
      };
    },
    decorate(prefix, draw, options) {
      const raw = host.raw();
      if (!raw) {
        return {
          refresh() {},
          stop() {},
        };
      }
      const handlerId = allocateHandlerId();
      let isStopped = false;
      const running = host.running();
      const listener = host.handlers().drawings();
      const rows = host.handlers().drawings();
      const keepHandlers = (drawn: Map<Snowflake, Iterable<HandlerId>>) => {
        for (const [id, own] of drawn) rows.set(id, own);
        const oldest = rows.dropOldest(MAX_CLICKABLE_ROWS);
        if (oldest.length > 0) host.raw()?.refreshDecorations(handlerId, JSON.stringify(oldest));
      };
      const drawOne = (id: Snowflake, own: Map<Snowflake, Iterable<HandlerId>>): DrawnDecoration => {
        try {
          const drawing = draw(id);
          const { tree = null, style = null } = drawing && "tag" in drawing ? { tree: drawing } : (drawing ?? {});
          const { root, nodes, handlers } = host.flatten(tree);
          own.set(id, handlers.keys());
          return {
            id,
            ...(root === null ? {} : { root, nodes }),
            ...(style === null ? {} : { style: normalizeStyle(style) }),
          };
        } catch (error) {
          host.logError(`could not draw on ${prefix}*: ${error}`);
          return { id };
        }
      };
      host.onEvent(handlerId, (event) => {
        if (isStopped || typeof event !== "object" || !("Submit" in event)) return;
        const ids = [...new Set(parseJsonOrNull<Snowflake[]>(event.Submit) ?? [])];
        if (ids.length === 0) return;
        const own = new Map(ids.map((id): [Snowflake, Iterable<HandlerId>] => [id, []]));
        host.raw()?.setDecorations(handlerId, JSON.stringify(ids.map((id) => drawOne(id, own))));
        keepHandlers(own);
        if (isStopped) rows.dropAll();
      });
      host.handlers().bound(handlerId);
      listener.set(prefix, [handlerId]);
      const { beside, before, without } = options ?? {};
      if (before) raw.addDecorator(prefix, handlerId, null, JSON.stringify({ before: { names: before, without } }));
      else raw.addDecorator(prefix, handlerId, beside);
      const decorator: Decorator = {
        refresh(id) {
          const ids = id === undefined ? undefined : JSON.stringify([id].flat().map(String));
          host.raw()?.refreshDecorations(handlerId, ids);
        },
        stop() {
          isStopped = true;
          running.delete(decorator);
          host.raw()?.removeDecorator(handlerId);
          rows.dropAll();
          listener.dropAll();
        },
      };
      running.add(decorator);
      return decorator;
    },
  };
  return client;
}
