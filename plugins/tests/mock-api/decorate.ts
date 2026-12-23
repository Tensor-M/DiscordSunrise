import type { DrawnDecoration, RawDecorate, StyleProps, UiNode } from "@sunrise/sdk";

/** Keeps what plugins draw. `show` stands for a row that comes on screen. */
export function createMockDecorate(send: (handlerId: number, eventJson: string) => void) {
  const decorators = new Map<number, { prefix: string; beside?: string; drawn: Map<string, DrawnDecoration> }>();
  const ask = (handlerId: number, ids: string[]) => {
    if (ids.length > 0) send(handlerId, JSON.stringify({ Submit: JSON.stringify(ids) }));
  };
  const state = { canReplaceStatusDots: true };
  const raw: RawDecorate = {
    canReplaceStatusDots: () => state.canReplaceStatusDots,
    addDecorator: (prefix, handlerId, beside) => void decorators.set(handlerId, { prefix, beside, drawn: new Map() }),
    setDecorations(handlerId, drawnJson) {
      for (const drawing of JSON.parse(drawnJson) as DrawnDecoration[]) {
        decorators.get(handlerId)?.drawn.set(drawing.id, drawing);
      }
    },
    refreshDecorations(handlerId, idsJson) {
      const known = [...(decorators.get(handlerId)?.drawn.keys() ?? [])];
      const ids: string[] = idsJson === undefined ? known : JSON.parse(idsJson);
      ask(handlerId, ids.filter((id) => known.includes(id)));
    },
    removeDecorator: (handlerId) => void decorators.delete(handlerId),
  };
  const drawings = (name: string): DrawnDecoration[] =>
    [...decorators].flatMap(([handlerId, { prefix, drawn }]) => {
      if (!name.startsWith(prefix)) return [];
      const id = name.slice(prefix.length).split("-").at(-1)!;
      if (!drawn.has(id)) ask(handlerId, [id]);
      return drawn.get(id) ?? [];
    });
  return {
    raw,
    /** Set `canReplaceStatusDots` to `false` for a Discord where that does not work. */
    state,
    get prefixes() {
      return [...decorators.values()].map(({ prefix }) => prefix);
    },
    /** Where the decorators for this prefix draw. */
    placesOf(prefix: string) {
      return [...decorators.values()].flatMap((it) => (it.prefix === prefix ? [it.beside ?? "end"] : []));
    },
    /** What is on the element with this name now, one entry per decorator that drew something. */
    show(name: string): UiNode[][] {
      return drawings(name).flatMap(({ root, nodes }) => (root == null ? [] : [nodes ?? []]));
    },
    /** How plugins changed the element with this name. */
    styles(name: string): StyleProps[] {
      return drawings(name).flatMap(({ style }) => (style ? [style] : []));
    },
  };
}
