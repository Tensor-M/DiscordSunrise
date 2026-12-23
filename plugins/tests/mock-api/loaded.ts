import type { LoadedMessage, RawLoaded } from "@sunrise/sdk";

export function createMockLoaded() {
  const messages: LoadedMessage[] = [];
  const handlers = new Map<number, (messagesJson: string) => void>();
  let nextId = 1;
  const raw: RawLoaded = {
    loaded: (channelId) =>
      JSON.stringify(messages.filter((message) => channelId === undefined || message.channel_id === channelId)),
    onLoaded: (handler) => {
      handlers.set(nextId, handler);
      return nextId++;
    },
    offLoaded: (id) => void handlers.delete(id),
  };
  return {
    raw,
    messages,
    get listening() {
      return handlers.size;
    },
    /** Discord loads `page`. */
    load(page: LoadedMessage[]) {
      messages.push(...page);
      for (const handler of handlers.values()) handler(JSON.stringify(page));
    },
  };
}
