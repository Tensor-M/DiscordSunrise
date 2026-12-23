export interface OutgoingMessage {
  content: string;
  readonly channelId: string;
  /** `null` in direct messages. */
  readonly guildId: string | null;
  /** The message that this is an edit of, `null` for a new one. */
  readonly editedId: string | null;
}

export type OutgoingAnswer = OutgoingMessage | null | void;

export interface OutgoingClient {
  /**
   * Runs before Discord sends one of the user's messages or saves an edit. Return the message with
   * another `content` to change it, or `null` to stop it. You can also return a promise. The text
   * stays in the message box until then, for up to 12 seconds, and also if something goes wrong.
   * Commands, stickers, GIFs and files without a text do not come through here.
   * Throws if Sunrise cannot change messages in this version of Discord.
   */
  onSend(handler: (message: OutgoingMessage) => OutgoingAnswer | Promise<OutgoingAnswer>): () => void;
}

/** The new text, `false` to stop the message, or `null` to leave it as it is. */
export type RawOutgoingAnswer = string | false | null;

export interface RawOutgoing {
  onSend(listener: (messageJson: string) => RawOutgoingAnswer | Promise<RawOutgoingAnswer>): number;
  offSend(id: number): void;
}

export function createOutgoing(raw: () => RawOutgoing): OutgoingClient {
  return {
    onSend(handler) {
      const id = raw().onSend((messageJson) => {
        const message = JSON.parse(messageJson) as OutgoingMessage;
        const toRaw = (answer: OutgoingAnswer): RawOutgoingAnswer =>
          answer === null ? false : answer ? answer.content : null;
        const answer = handler(message);
        return answer instanceof Promise ? answer.then(toRaw) : toRaw(answer);
      });
      return () => raw().offSend(id);
    },
  };
}
