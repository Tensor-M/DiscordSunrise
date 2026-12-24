import { parseJsonOrNull } from "../json.ts";
import { createLifecycle } from "../lifecycle.ts";
import type { HandlerId, NodeId, Snowflake, StyleProps, UiEvent, UiNode } from "../types.ts";
import { allocateHandlerId, normalizeStyle, type VNode, type VNodeStyle } from "../ui.ts";

export interface Decorator {
  refresh(id?: Snowflake | Snowflake[]): void;
  stop(): void;
}

export type Drawing = VNode | { tree?: VNode | null; style?: VNodeStyle | null };

export interface DecorateOptions {
  beside?: "name";
}

export interface DecorateClient {
  decorate(prefix: string, draw: (id: Snowflake) => Drawing | null, options?: DecorateOptions): Decorator;
  replaceStatusDots(draw: (id: Snowflake) => VNode | null): Decorator;
  canReplaceStatusDots(): boolean;
}

export interface DrawnDecoration {
  id: Snowflake;
  root?: NodeId | null;
  nodes?: UiNode[];
  style?: StyleProps;
}

export interface RawDecorate {
  canReplaceStatusDots(): boolean;
  addDecorator(prefix: string, handlerId: HandlerId, beside?: string): void;
  setDecorations(handlerId: HandlerId, drawnJson: string): void;
  refreshDecorations(handlerId: HandlerId, idsJson?: string): void;
  removeDecorator(handlerId: HandlerId): void;
}

interface DecorateHost {
  raw(): RawDecorate | undefined;
  onEvent(handlerId: HandlerId, handler: (event: UiEvent) => void): (() => void) | void;
  flatten(tree: VNode | null): { root: NodeId | null; nodes: UiNode[]; dispose?: () => void };
  logError(message: string): void;
}

const STATUS_DOT = "avatar-status-";

export function createDecorate(host: DecorateHost): DecorateClient {
  const client: DecorateClient = {
    replaceStatusDots: (draw) => client.decorate(STATUS_DOT, draw),
    canReplaceStatusDots: () => Boolean(host.raw()?.canReplaceStatusDots()),
    decorate(prefix, draw, options) {
      const raw = host.raw();
      if (!raw) {
        return {
          refresh() {},
          stop() {},
        };
      }
      const handlerId = allocateHandlerId();
      const drawnDisposers = new Map<Snowflake, () => void>();
      let offEvent: (() => void) | void;
      const life = createLifecycle(() => {
        offEvent?.();
        for (const dispose of drawnDisposers.values()) dispose();
        drawnDisposers.clear();
        host.raw()?.removeDecorator(handlerId);
      });
      const drawOne = (id: Snowflake): DrawnDecoration => {
        drawnDisposers.get(id)?.();
        drawnDisposers.delete(id);
        try {
          const drawing = draw(id);
          const { tree = null, style = null } = drawing && "tag" in drawing ? { tree: drawing } : (drawing ?? {});
          const { root, nodes, dispose } = host.flatten(tree);
          if (dispose) {
            if (life.active) drawnDisposers.set(id, dispose);
            else dispose();
          }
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
      offEvent = host.onEvent(
        handlerId,
        life.guard((event) => {
          if (typeof event !== "object" || !("Submit" in event)) return;
          const ids = parseJsonOrNull<Snowflake[]>(event.Submit);
          if (!ids) return;
          const drawn = ids.map(drawOne);
          if (!life.active) return;
          host.raw()?.setDecorations(handlerId, JSON.stringify(drawn));
        }),
      );
      try {
        raw.addDecorator(prefix, handlerId, options?.beside);
      } catch (error) {
        offEvent?.();
        throw error;
      }
      return {
        refresh(id) {
          if (!life.active) return;
          const ids = id === undefined ? undefined : JSON.stringify([id].flat().map(String));
          host.raw()?.refreshDecorations(handlerId, ids);
        },
        stop: life.dispose,
      };
    },
  };
  return client;
}
