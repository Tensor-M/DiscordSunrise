import type { OutgoingMessage, RawOutgoing } from "@sunrise/sdk";

/** Messages that go through the plugin when a test calls `send`. */
export function createMockOutgoing() {
  let nextId = 1;
  const listeners = new Map<number, Parameters<RawOutgoing["onSend"]>[0]>();
  const raw: RawOutgoing = {
    onSend(listener) {
      listeners.set(nextId, listener);
      return nextId++;
    },
    offSend: (id) => void listeners.delete(id),
  };
  return {
    raw,
    get listening() {
      return listeners.size;
    },
    /** What Discord would send, or `null` if the text stays in the message box. */
    async send(content: string, more: Partial<OutgoingMessage> = {}): Promise<string | null> {
      for (const listener of [...listeners.values()]) {
        const message = { channelId: "200", guildId: null, editedId: null, ...more, content };
        try {
          const answer = await listener(JSON.stringify(message));
          if (answer === false || answer === "") return null;
          content = answer ?? content;
        } catch {
          return null;
        }
      }
      return content;
    },
  };
}
