import type { DrawnDecoration, RawDecorate, UiNode } from "@sunrise/sdk";

/** Keeps what plugins draw. `show` stands for a row that comes on screen. */
export function createMockDecorate(send: (handlerId: number, eventJson: string) => void) {
  const decorators = new Map<number, { prefix: string; drawn: Map<string, UiNode[] | null> }>();
  const ask = (handlerId: number, ids: string[]) => {
    if (ids.length > 0) send(handlerId, JSON.stringify({ Submit: JSON.stringify(ids) }));
  };
  const raw: RawDecorate = {
    addDecorator: (prefix, handlerId) => void decorators.set(handlerId, { prefix, drawn: new Map() }),
    setDecorations(handlerId, drawnJson) {
      for (const { id, root, nodes } of JSON.parse(drawnJson) as DrawnDecoration[]) {
        decorators.get(handlerId)?.drawn.set(id, root == null ? null : (nodes ?? []));
      }
    },
    refreshDecorations(handlerId, idsJson) {
      const known = [...(decorators.get(handlerId)?.drawn.keys() ?? [])];
      const ids: string[] = idsJson === undefined ? known : JSON.parse(idsJson);
      ask(handlerId, ids.filter((id) => known.includes(id)));
    },
    removeDecorator: (handlerId) => void decorators.delete(handlerId),
  };
  return {
    raw,
    get prefixes() {
      return [...decorators.values()].map(({ prefix }) => prefix);
    },
    /** What is on the element with this name now, one entry per decorator that drew something. */
    show(name: string): UiNode[][] {
      return [...decorators].flatMap(([handlerId, { prefix, drawn }]) => {
        if (!name.startsWith(prefix)) return [];
        const id = name.slice(prefix.length).split("-").at(-1)!;
        if (!drawn.has(id)) ask(handlerId, [id]);
        const nodes = drawn.get(id);
        return nodes ? [nodes] : [];
      });
    },
  };
}
