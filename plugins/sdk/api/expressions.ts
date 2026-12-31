import { parseJsonOrNull } from "../json.ts";
import type { HandlerId, Snowflake, UiEvent } from "../types.ts";

export type ExpressionKind = "emoji" | "sticker";

export interface ClickedExpression {
  kind: ExpressionKind;
  id: Snowflake;
  animated: boolean;
  format: "png" | "gif" | "lottie";
  /** Known at once in the emoji picker. Otherwise `load` finds it. */
  name?: string | null;
}

/** A server that the user may add emojis and stickers to. */
export interface ExpressionServer {
  id: Snowflake;
  name: string;
  /** For `ui.image`. Null until it is loaded, and for servers without one. */
  icon: string | null;
}

export interface LoadedExpression {
  /** For `ui.image`. Null if it could not be loaded. */
  picture: string | null;
  /** Null if no loaded message has the emoji or sticker in it. */
  name: string | null;
}

export type AddedExpression = { ok: true } | { ok: false; code?: number | null; message?: string };

export interface ExpressionMenuItemOptions {
  emojiLabel: string;
  stickerLabel: string;
  onClick: (clicked: ClickedExpression) => void;
}

export interface NewExpression {
  serverId: Snowflake;
  expression: ClickedExpression;
  name: string;
}

export interface ExpressionsClient {
  /** Adds an item to the menu of messages, when it was opened on an emoji or sticker. */
  addMenuItem(options: ExpressionMenuItemOptions): () => void;
  servers(): ExpressionServer[];
  /** `loaded` runs each time a few more of the icons in `servers()` are there. */
  loadServerIcons(loaded: () => void): () => void;
  load(expression: ClickedExpression, done: (loaded: LoadedExpression) => void): () => void;
  /** Works once for each click, for an emoji or sticker that was loaded before. */
  add(options: NewExpression, done: (added: AddedExpression) => void): () => void;
}

export interface RawExpressions {
  showMenuItem(emojiLabel: string, stickerLabel: string, handlerId: HandlerId): void;
  hideMenuItem(): void;
  servers(): string;
  loadServerIcons(handlerId: HandlerId): void;
  load(expressionJson: string, handlerId: HandlerId): void;
  add(serverId: Snowflake, expressionJson: string, name: string, handlerId: HandlerId): void;
}

type Listen = (run: (event: UiEvent, stop: () => void) => void) => { id: HandlerId; cancel: () => void };

function answerIn<T>(event: UiEvent): T | null {
  return typeof event === "object" && "Input" in event ? parseJsonOrNull<T>(event.Input) : null;
}

export function createExpressions(raw: () => RawExpressions, listen: Listen): ExpressionsClient {
  let menuItems = 0;

  const ask = <T>(send: (handlerId: HandlerId) => void, done: (answer: T) => void): (() => void) => {
    const { id, cancel } = listen((event, stop) => {
      const answer = answerIn<T>(event);
      if (!answer) return;
      stop();
      done(answer);
    });
    try {
      send(id);
    } catch (error) {
      cancel();
      throw error;
    }
    return cancel;
  };

  return {
    addMenuItem({ emojiLabel, stickerLabel, onClick }) {
      const host = raw();
      const { id, cancel } = listen((event) => {
        if (typeof event !== "object" || !("Submit" in event)) return;
        const clicked = parseJsonOrNull<ClickedExpression>(event.Submit);
        if (clicked) onClick(clicked);
      });
      try {
        host.showMenuItem(emojiLabel, stickerLabel, id);
      } catch (error) {
        cancel();
        throw error;
      }
      const generation = ++menuItems;
      let disposed = false;
      return () => {
        if (disposed) return;
        disposed = true;
        cancel();
        if (generation === menuItems) host.hideMenuItem();
      };
    },
    servers: () => parseJsonOrNull<ExpressionServer[]>(raw().servers()) ?? [],
    loadServerIcons(loaded) {
      const { id, cancel } = listen((event, stop) => {
        const answer = answerIn<{ done: boolean }>(event);
        if (!answer) return;
        if (answer.done) stop();
        loaded();
      });
      try {
        raw().loadServerIcons(id);
      } catch (error) {
        cancel();
        throw error;
      }
      return cancel;
    },
    load: (expression, done) => ask((id) => raw().load(JSON.stringify(expression), id), done),
    add: ({ serverId, expression, name }, done) =>
      ask((id) => raw().add(serverId, JSON.stringify(expression), name, id), done),
  };
}
