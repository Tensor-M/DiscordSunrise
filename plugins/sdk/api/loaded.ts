import { parseJsonOrNull } from "../json.ts";

export interface LoadedMessage {
  id: string;
  channel_id: string;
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
  loaded(channelId?: string): LoadedMessage[];
  get(id: string): LoadedMessage | null;
  keep(id: string): boolean;
  forget(id?: string): void;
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
    loaded: (channelId) => parseJsonOrNull<LoadedMessage[]>(raw().loaded(channelId)) ?? [],
    get: (id) => parseJsonOrNull<LoadedMessage>(raw().get(id)),
    keep: (id) => raw().keep(id),
    forget: (id) => raw().forget(id),
    onLoaded(handler) {
      const host = raw();
      const id = host.onLoaded((messagesJson) => {
        const messages = parseJsonOrNull<LoadedMessage[]>(messagesJson);
        if (messages) handler(messages);
      });
      return () => host.offLoaded(id);
    },
  };
}
