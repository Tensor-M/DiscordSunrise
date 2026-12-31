import { parseJsonOrNull } from "../json.ts";

export interface OutgoingMessage {
  content: string;
  readonly channelId: string;
  readonly guildId: string | null;
  readonly editedId: string | null;
}

export type OutgoingAnswer = OutgoingMessage | null | void;

export interface OutgoingClient {
  onSend(handler: (message: OutgoingMessage) => OutgoingAnswer | Promise<OutgoingAnswer>): () => void;
}

export type RawOutgoingAnswer = string | false | null;

export interface RawOutgoing {
  onSend(listener: (messageJson: string) => RawOutgoingAnswer | Promise<RawOutgoingAnswer>): number;
  offSend(id: number): void;
}

export function createOutgoing(raw: () => RawOutgoing): OutgoingClient {
  return {
    onSend(handler) {
      const host = raw();
      const id = host.onSend((messageJson) => {
        const message = parseJsonOrNull<OutgoingMessage>(messageJson);
        if (!message) return null;
        const toRaw = (answer: OutgoingAnswer): RawOutgoingAnswer =>
          answer === null ? false : answer ? answer.content : null;
        const answer = handler(message);
        return answer instanceof Promise ? answer.then(toRaw) : toRaw(answer);
      });
      let disposed = false;
      return () => {
        if (disposed) return;
        disposed = true;
        host.offSend(id);
      };
    },
  };
}
