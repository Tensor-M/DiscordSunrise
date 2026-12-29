import type { DrawnDecoration, RawDecorate, StyleProps, UiNode } from "@sunrise/sdk";

const MAX_ROWS = 1024;
const KEPT_ROWS = 768;

export function createMockDecorate(send: (handlerId: number, eventJson: string) => void) {
  type Rows = Map<string, DrawnDecoration | null>;
  const decorators = new Map<number, { prefix: string; place: string; rows: Rows }>();
  const ask = (handlerId: number, ids: string[]) => {
    if (ids.length > 0) send(handlerId, JSON.stringify({ Submit: JSON.stringify(ids) }));
  };
  const state = {
    canReplaceStatusDots: true,
    canShowMenuTranslate: true,
    isMenuTranslateTaken: false,
  };
  let menuTranslate: number | null = null;
  const raw: RawDecorate = {
    canReplaceStatusDots: () => state.canReplaceStatusDots,
    addDecorator: (prefix, handlerId, beside, placeJson) =>
      void decorators.set(handlerId, { prefix, place: placeJson ?? beside ?? "end", rows: new Map() }),
    setDecorations(handlerId, drawnJson) {
      for (const drawing of JSON.parse(drawnJson) as DrawnDecoration[]) {
        const rows = decorators.get(handlerId)?.rows;
        if (rows?.has(drawing.id)) rows.set(drawing.id, drawing);
      }
    },
    refreshDecorations(handlerId, idsJson) {
      const known = [...(decorators.get(handlerId)?.rows.keys() ?? [])];
      const ids: string[] = idsJson === undefined ? known : JSON.parse(idsJson);
      ask(handlerId, ids.filter((id) => known.includes(id)));
    },
    removeDecorator: (handlerId) => void decorators.delete(handlerId),
    canShowMenuTranslate: () => state.canShowMenuTranslate,
    showMenuTranslate(handlerId) {
      if (state.isMenuTranslateTaken) throw new Error("menu translate handler is already owned by plugin 'other'");
      menuTranslate = handlerId;
    },
    hideMenuTranslate(handlerId) {
      if (menuTranslate === handlerId) menuTranslate = null;
    },
  };
  const see = (rows: Rows, id: string) => {
    const row = rows.get(id);
    if (row === undefined && rows.size >= MAX_ROWS) {
      for (const old of [...rows.keys()].slice(0, rows.size - KEPT_ROWS)) rows.delete(old);
    }
    rows.delete(id);
    rows.set(id, row ?? null);
    return row !== undefined;
  };
  const drawings = (name: string): DrawnDecoration[] =>
    [...decorators].flatMap(([handlerId, { prefix, rows }]) => {
      if (!name.startsWith(prefix)) return [];
      const id = name.slice(prefix.length).split("-").at(-1)!;
      if (!see(rows, id)) ask(handlerId, [id]);
      return rows.get(id) ?? [];
    });
  return {
    raw,
    state,
    get prefixes() {
      return [...decorators.values()].map(({ prefix }) => prefix);
    },
    placesOf(prefix: string) {
      return [...decorators.values()].flatMap((it) => (it.prefix === prefix ? [it.place] : []));
    },
    get isMenuTranslateShown() {
      return menuTranslate !== null;
    },
    pressMenuTranslate(id: string, language: string | null = null) {
      if (menuTranslate !== null) send(menuTranslate, JSON.stringify({ Submit: JSON.stringify({ id, language }) }));
    },
    clear() {
      decorators.clear();
      menuTranslate = null;
    },
    get shownNodes(): UiNode[] {
      return [...decorators.values()].flatMap(({ rows }) => [...rows.values()].flatMap((row) => row?.nodes ?? []));
    },
    get listeners() {
      return [...decorators.keys(), ...(menuTranslate === null ? [] : [menuTranslate])];
    },
    show(name: string): UiNode[][] {
      return drawings(name).flatMap(({ root, nodes }) => (root == null ? [] : [nodes ?? []]));
    },
    styles(name: string): StyleProps[] {
      return drawings(name).flatMap(({ style }) => (style ? [style] : []));
    },
  };
}
