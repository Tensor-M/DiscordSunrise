import type { AddedExpression, ClickedExpression, ExpressionServer, LoadedExpression, RawExpressions } from "@sunrise/sdk";

export function createMockExpressions(send: (handlerId: number, eventJson: string) => void) {
  const answer = (handlerId: number | undefined, value: unknown) => {
    if (handlerId !== undefined) send(handlerId, JSON.stringify({ Input: JSON.stringify(value) }));
  };
  const state = {
    servers: [] as ExpressionServer[],
    serversCalls: 0,
    menuItem: null as { emojiLabel: string; stickerLabel: string; handlerId: number } | null,
    iconRequests: [] as number[],
    loads: [] as { expression: ClickedExpression; handlerId: number }[],
    adds: [] as { serverId: string; expression: ClickedExpression; name: string; handlerId: number }[],
  };
  const raw: RawExpressions = {
    showMenuItem: (emojiLabel, stickerLabel, handlerId) => void (state.menuItem = { emojiLabel, stickerLabel, handlerId }),
    hideMenuItem: () => void (state.menuItem = null),
    servers: () => {
      state.serversCalls += 1;
      return JSON.stringify(state.servers);
    },
    loadServerIcons: (handlerId) => void state.iconRequests.push(handlerId),
    load: (json, handlerId) => void state.loads.push({ expression: JSON.parse(json), handlerId }),
    add: (serverId, json, name, handlerId) =>
      void state.adds.push({ serverId, expression: JSON.parse(json), name, handlerId }),
  };
  return {
    raw,
    state,
    click(clicked: ClickedExpression) {
      if (state.menuItem) send(state.menuItem.handlerId, JSON.stringify({ Submit: JSON.stringify(clicked) }));
    },
    finishLoad: (loaded: LoadedExpression) => answer(state.loads.at(-1)?.handlerId, loaded),
    finishIcons: (done = true, icons?: Record<string, string>) => {
      const delta =
        icons ??
        Object.fromEntries(
          state.servers.flatMap((server) => (server.icon ? [[server.id, server.icon]] : [])),
        );
      answer(state.iconRequests.at(-1), { done, icons: delta });
    },
    finishAdd: (added: AddedExpression) => answer(state.adds.at(-1)?.handlerId, added),
  };
}
