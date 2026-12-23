/** A message the way Discord sends it. The same fields as the payload of `MESSAGE_CREATE`. */
export interface LoadedMessage {
  id: string;
  channel_id: string;
  /** Missing in direct messages, but also if Sunrise does not know the channel. */
  guild_id?: string;
  author: { id: string; username: string; global_name?: string | null; avatar?: string | null; bot?: boolean };
  content: string;
  timestamp: string;
  edited_timestamp: string | null;
  type: number;
  flags?: number;
  attachments: { id: string; filename: string; url: string; content_type?: string; size: number }[];
  [field: string]: any;
}

export interface LoadedClient {
  /**
   * The newest messages that Discord has loaded, oldest first: 200 of one channel, or of all channels together.
   * Deleted messages are not in it.
   */
  loaded(channelId?: string): LoadedMessage[];
  /** One message. In a gateway listener it is still the way it was before the event. */
  get(id: string): LoadedMessage | null;
  /**
   * Goes on showing a message that is being deleted, until `forget` or until the plugin stops. Call it from a
   * `MESSAGE_DELETE` listener and let the event pass. Nothing is written to the disk, and the oldest ones go first when
   * there are too many. False if Sunrise does not know the message or cannot do it in this version of Discord.
   */
  keep(id: string): boolean;
  /**
   * Stops showing one kept message, or all of them, and lets go of their text. With an ID, Sunrise forgets the earlier
   * versions of that message too, even if it was never deleted.
   */
  forget(id?: string): void;
  /**
   * Runs `handler` with messages that Discord loads from now on: when a chat is opened, scrolled or read again after
   * the connection was lost. New messages come with `MESSAGE_CREATE` instead.
   */
  onLoaded(handler: (messages: LoadedMessage[]) => void): () => void;
}

export interface RawLoaded {
  loaded(channelId?: string): string;
  get(id: string): string | null | undefined;
  keep(id: string): boolean;
  forget(id?: string): void;
  onLoaded(handler: (messagesJson: string) => void): number;
  offLoaded(id: number): void;
}

export function createLoaded(raw: () => RawLoaded): LoadedClient {
  return {
    loaded: (channelId) => JSON.parse(raw().loaded(channelId)),
    get: (id) => JSON.parse(raw().get(id) ?? "null"),
    keep: (id) => raw().keep(id),
    forget: (id) => raw().forget(id),
    onLoaded(handler) {
      const host = raw();
      const id = host.onLoaded((messagesJson) => handler(JSON.parse(messagesJson)));
      return () => host.offLoaded(id);
    },
  };
}
