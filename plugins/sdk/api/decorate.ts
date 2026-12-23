import type { HandlerId, NodeId, Snowflake, StyleProps, UiEvent, UiNode } from "../types.ts";
import { allocateHandlerId, normalizeStyle, type VNode, type VNodeStyle } from "../ui.ts";

export interface Decorator {
  /** Draws again for one ID, for several, or for all of them. The old drawing stays until then. */
  refresh(id?: Snowflake | Snowflake[]): void;
  stop(): void;
}

/** Something to add to an element, a change to how the element itself looks, or both. */
export type Drawing = VNode | { tree?: VNode | null; style?: VNodeStyle | null };

export interface DecorateOptions {
  /**
   * `"name"` puts the drawing right after the name of the person that the element is about, in
   * the same line. If there is no name on it, it goes to the end of a row, and is left out
   * anywhere else. Without this option it always goes to the end.
   */
  beside?: "name";
}

export interface DecorateClient {
  /**
   * Draws on every element whose name is `prefix` and an ID, like `member-row-` or
   * `message-content-`. If a name has several IDs, `draw` gets the last one.
   *
   * `draw` runs in the background the first time an ID is on screen. Its answer is kept, also
   * `null` for nothing, until `refresh` is called.
   */
  decorate(prefix: string, draw: (id: Snowflake) => Drawing | null, options?: DecorateOptions): Decorator;
  /**
   * Draws in place of the dot on avatars that shows whether someone is online. The ring around it
   * stays, and an icon without a width gets the size that fits. Discord keeps its dot where `draw`
   * returns `null`, and always for people who are offline or typing, or for whom it shows a phone
   * or a VR headset itself.
   *
   * `draw` gets the ID of the person, or of the direct message if Discord only knows that.
   */
  replaceStatusDots(draw: (id: Snowflake) => VNode | null): Decorator;
  /** Whether `replaceStatusDots` works in this version of Discord. */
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
  raw(): RawDecorate;
  onEvent(handlerId: HandlerId, handler: (event: UiEvent) => void): void;
  flatten(tree: VNode | null): { root: NodeId | null; nodes: UiNode[] };
  logError(message: string): void;
}

/** What Sunrise calls the dot on an avatar. */
const STATUS_DOT = "avatar-status-";

export function createDecorate(host: DecorateHost): DecorateClient {
  const client: DecorateClient = {
    replaceStatusDots: (draw) => client.decorate(STATUS_DOT, draw),
    canReplaceStatusDots: () => host.raw().canReplaceStatusDots(),
    decorate(prefix, draw, options) {
      const handlerId = allocateHandlerId();
      const drawOne = (id: Snowflake): DrawnDecoration => {
        try {
          const drawing = draw(id);
          const { tree = null, style = null } = drawing && "tag" in drawing ? { tree: drawing } : (drawing ?? {});
          const { root, nodes } = host.flatten(tree);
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
        if (typeof event !== "object" || !("Submit" in event)) return;
        const ids: Snowflake[] = JSON.parse(event.Submit);
        host.raw().setDecorations(handlerId, JSON.stringify(ids.map(drawOne)));
      });
      host.raw().addDecorator(prefix, handlerId, options?.beside);
      return {
        refresh(id) {
          const ids = id === undefined ? undefined : JSON.stringify([id].flat().map(String));
          host.raw().refreshDecorations(handlerId, ids);
        },
        stop: () => host.raw().removeDecorator(handlerId),
      };
    },
  };
  return client;
}
