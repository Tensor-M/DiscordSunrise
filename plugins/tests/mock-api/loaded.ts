import type { LoadedMessage, RawLoaded } from "@sunrise/sdk";

export function createMockLoaded() {
  const messages: LoadedMessage[] = [];
  const kept = new Set<string>();
  const handlers = new Map<number, (messagesJson: string) => void>();
  let nextId = 1;
  const raw: RawLoaded = {
    loaded: (channelId) =>
      JSON.stringify(messages.filter((message) => channelId === undefined || message.channel_id === channelId)),
    get: (id) => {
      const message = messages.find((message) => message.id === id);
      return message && JSON.stringify(message);
    },
    keep: (id) => {
      const isKnown = messages.some((message) => message.id === id);
      if (isKnown) kept.add(id);
      return isKnown;
    },
    forget: (id) => void (id === undefined ? kept.clear() : kept.delete(id)),
    onLoaded: (handler) => {
      handlers.set(nextId, handler);
      return nextId++;
    },
    offLoaded: (id) => void handlers.delete(id),
  };
  return {
    raw,
    messages,
    /** The messages that stay on screen although they are deleted. */
    kept,
    get listening() {
      return handlers.size;
    },
    /** Discord loads `page`. Messages it had already are replaced. */
    load(page: LoadedMessage[]) {
      for (const message of page) {
        const at = messages.findIndex(({ id }) => id === message.id);
        messages.splice(at < 0 ? messages.length : at, at < 0 ? 0 : 1, message);
      }
      for (const handler of handlers.values()) handler(JSON.stringify(page));
    },
  };
}
