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
  /**
   * Runs `handler` with messages that Discord loads from now on: when a chat is opened, scrolled or read again after
   * the connection was lost. New messages come with `MESSAGE_CREATE` instead.
   */
  onLoaded(handler: (messages: LoadedMessage[]) => void): () => void;
}

export interface RawLoaded {
  loaded(channelId?: string): string;
  onLoaded(handler: (messagesJson: string) => void): number;
  offLoaded(id: number): void;
}

export function createLoaded(raw: () => RawLoaded): LoadedClient {
  return {
    loaded: (channelId) => JSON.parse(raw().loaded(channelId)),
    onLoaded(handler) {
      const host = raw();
      const id = host.onLoaded((messagesJson) => handler(JSON.parse(messagesJson)));
      return () => host.offLoaded(id);
    },
  };
}
