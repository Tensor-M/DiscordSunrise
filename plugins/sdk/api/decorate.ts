import type { HandlerId, NodeId, Snowflake, UiEvent, UiNode } from "../types.ts";
import { allocateHandlerId, type VNode } from "../ui.ts";

export interface Decorator {
  /** Draws again for one ID, for several, or for all of them. The old drawing stays until then. */
  refresh(id?: Snowflake | Snowflake[]): void;
  stop(): void;
}

export interface DecorateClient {
  /**
   * Draws on every element whose name is `prefix` and an ID, like `member-row-` or
   * `message-content-`. If a name has several IDs, `draw` gets the last one.
   *
   * `draw` runs in the background the first time an ID is on screen. Its answer is kept, also
   * `null` for nothing, until `refresh` is called.
   */
  decorate(prefix: string, draw: (id: Snowflake) => VNode | null): Decorator;
}

export interface DrawnDecoration {
  id: Snowflake;
  root?: NodeId | null;
  nodes?: UiNode[];
}

export interface RawDecorate {
  addDecorator(prefix: string, handlerId: HandlerId): void;
  setDecorations(handlerId: HandlerId, drawnJson: string): void;
  refreshDecorations(handlerId: HandlerId, idsJson?: string): void;
  removeDecorator(handlerId: HandlerId): void;
}

interface DecorateHost {
  raw(): RawDecorate;
  onEvent(handlerId: HandlerId, handler: (event: UiEvent) => void): void;
  flatten(tree: VNode | null): { root: NodeId | null; nodes: UiNode[] };
  logError(message: string): void;
}

export function createDecorate(host: DecorateHost): DecorateClient {
  return {
    decorate(prefix, draw) {
      const handlerId = allocateHandlerId();
      const drawOne = (id: Snowflake): DrawnDecoration => {
        try {
          const { root, nodes } = host.flatten(draw(id));
          return root === null ? { id } : { id, root, nodes };
        } catch (error) {
          host.logError(`could not draw on ${prefix}*: ${error}`);
          return { id };
        }
      };
      host.onEvent(handlerId, (event) => {
        if (typeof event !== "object" || !("Submit" in event)) return;
        const ids: Snowflake[] = JSON.parse(event.Submit);
        host.raw().setDecorations(handlerId, JSON.stringify(ids.map(drawOne)));
      });
      host.raw().addDecorator(prefix, handlerId);
      return {
        refresh(id) {
          const ids = id === undefined ? undefined : JSON.stringify([id].flat().map(String));
          host.raw().refreshDecorations(handlerId, ids);
        },
        stop: () => host.raw().removeDecorator(handlerId),
      };
    },
  };
}
