import {
  OptionType,
  definePlugin,
  definePluginSettings,
  ui,
  type FetchResponse,
  type LoadedMessage,
  type OutgoingMessage,
  type SunriseClient,
  type VNode,
} from "@sunrise/sdk";

const LANGUAGES: Record<string, string> = {
  ar: "Arabic",
  bg: "Bulgarian",
  "zh-CN": "Chinese (simplified)",
  "zh-TW": "Chinese (traditional)",
  cs: "Czech",
  da: "Danish",
  nl: "Dutch",
  en: "English",
  et: "Estonian",
  fi: "Finnish",
  fr: "French",
  de: "German",
  el: "Greek",
  he: "Hebrew",
  hi: "Hindi",
  hu: "Hungarian",
  id: "Indonesian",
  it: "Italian",
  ja: "Japanese",
  ko: "Korean",
  lv: "Latvian",
  lt: "Lithuanian",
  no: "Norwegian",
  pl: "Polish",
  "pt-BR": "Portuguese (Brazil)",
  "pt-PT": "Portuguese (Portugal)",
  ro: "Romanian",
  ru: "Russian",
  sk: "Slovak",
  sl: "Slovenian",
  es: "Spanish",
  sv: "Swedish",
  th: "Thai",
  tr: "Turkish",
  uk: "Ukrainian",
  vi: "Vietnamese",
};

type ServiceId = "google" | "google-cloud" | "deepl" | "libretranslate";

const SERVICES: Record<ServiceId, string> = {
  google: "Google",
  "google-cloud": "Google Cloud",
  deepl: "DeepL",
  libretranslate: "LibreTranslate",
};

const languageOptions = Object.entries(LANGUAGES).map(([value, label]) => ({ value, label }));

export const settings = definePluginSettings({
  service: {
    type: OptionType.SELECT,
    title: "Translation service",
    description: "Gets the text that you translate. Google works without a key, but can refuse if it gets too much.",
    default: "google",
    options: [
      { label: "Google", value: "google", default: true },
      { label: "Google Cloud (with a key)", value: "google-cloud" },
      { label: "DeepL (with a key)", value: "deepl" },
      { label: "LibreTranslate (your own server)", value: "libretranslate" },
    ],
  },
  key: {
    type: OptionType.SECRET,
    title: "API key",
    description: "For Google Cloud, DeepL, or a LibreTranslate server that asks for one. Windows keeps it encrypted.",
    default: "",
  },
  server: {
    type: OptionType.STRING,
    title: "LibreTranslate server",
    description: "Like http://localhost:5000. Without https, it has to be on this PC or in your home network.",
    default: "",
  },
  language: {
    type: OptionType.SELECT,
    title: "Translate messages into",
    description: "",
    default: "en",
    options: languageOptions,
  },
  auto: {
    type: OptionType.BOOLEAN,
    title: "Translate messages automatically",
    description: "Sends every message you see to the translation service, except your own.",
    default: false,
  },
  writeLanguage: {
    type: OptionType.SELECT,
    title: "Translate what you write into",
    description: "Turn this on and off with the button in the chat bar.",
    default: "en",
    options: languageOptions,
  },
  button: {
    type: OptionType.BOOLEAN,
    title: "Show the button in the chat bar",
    description: "It translates what you write before it is sent.",
    default: true,
  },
});

export interface Translation {
  text: string;
  /** As the service calls the language. `null` if it does not say. */
  from: string | null;
}

/** Text that no service may touch, or a link, a mention or a piece of code would break. */
const KEPT = new RegExp(
  [
    /^@silent(?=\s)/,
    /```[\s\S]*?```/,
    /`[^`\n]+`/,
    /<(?:@[!&]?\d+|#\d+|a?:\w+:\d+|\/[^:<>]+:\d+|t:-?\d+(?::\w)?|id:[\w:]+)>/,
    /<?https?:\/\/[^\s<>]+>?/,
    /:(?:[a-z][\w+~-]*|[+-]1):/,
    /[@#][\p{L}\p{N}_][\p{L}\p{N}_.-]*/u,
  ]
    .map((kept) => kept.source)
    .join("|"),
  "giu",
);
const LETTER = /\p{L}/u;
const MAX_PIECES = 6;

export function hasWords(text: string): boolean {
  return LETTER.test(text.replace(KEPT, ""));
}

/** Puts back what was kept, or returns `null` if a mark got lost, moved into a word, or doubled. */
function putBack(text: string, kept: string[]): string | null {
  const found: number[] = [];
  const whole = text.replace(/⟦\s*(\d+)\s*⟧/g, (_mark, index) => {
    found.push(Number(index));
    return kept[Number(index)] ?? "";
  });
  const isComplete = found.length === kept.length && new Set(found).size === found.length;
  return isComplete && found.every((index) => index < kept.length) && !/[⟦⟧]/.test(whole) ? whole : null;
}

const baseLanguage = (code: string) => code.toLowerCase().split(/[-_]/)[0].replace(/^(nb|nn)$/, "no").replace(/^iw$/, "he");

/** Whether text in the language `from` can stay as it is. */
export function isLanguage(from: string | null, to: string): boolean {
  if (!from || baseLanguage(from) !== baseLanguage(to)) return false;
  // Simplified and traditional Chinese are written differently.
  return baseLanguage(to) !== "zh" || !/-/.test(from) || from.toLowerCase() === to.toLowerCase();
}

export function languageName(code: string): string {
  const base = baseLanguage(code);
  const known = LANGUAGES[code] ?? LANGUAGES[base];
  if (known) return known;
  const variant = Object.keys(LANGUAGES).find((language) => baseLanguage(language) === base);
  return variant ? LANGUAGES[variant].replace(/ \(.*\)$/, "") : code.toUpperCase();
}

const inSettings = "in Translate's settings";

function parse<T>(name: string, response: FetchResponse): T {
  try {
    return JSON.parse(response.body) as T;
  } catch {
    throw new Error(`${name} sent an answer that makes no sense (${response.status})`);
  }
}

function refuse(name: string, status: number): never {
  if (status === 401 || status === 403) throw new Error(`${name} does not accept the API key. Check it ${inSettings}`);
  if (status === 429) throw new Error(`${name} gets too many requests right now. Try again later`);
  throw new Error(`${name} could not translate this (error ${status})`);
}

const isOk = (response: FetchResponse) => response.status >= 200 && response.status < 300;

function needKey(name: string): string {
  const key = String(settings.store.key).trim();
  if (!key) throw new Error(`${name} needs an API key. Enter it ${inSettings}`);
  return key;
}

function postJson(ctx: SunriseClient, url: string, body: unknown, headers: Record<string, string> = {}) {
  return ctx.fetch(url, {
    method: "POST",
    headers: { "Content-Type": "application/json", ...headers },
    body: JSON.stringify(body),
  });
}

const DEEPL_TARGETS: Record<string, string> = {
  en: "EN-US",
  no: "NB",
  "zh-CN": "ZH-HANS",
  "zh-TW": "ZH-HANT",
};
const LIBRE_TARGETS: Record<string, string> = {
  no: "nb",
  "pt-BR": "pt",
  "pt-PT": "pt",
  "zh-CN": "zh",
  "zh-TW": "zt",
};

type Ask = (ctx: SunriseClient, text: string, to: string) => Promise<Translation>;

const askService: Record<ServiceId, Ask> = {
  async google(ctx, text, to) {
    const response = await ctx.fetch(
      `https://translate.googleapis.com/translate_a/single?client=gtx&dt=t&dj=1&sl=auto&tl=${to}`,
      {
        method: "POST",
        headers: { "Content-Type": "application/x-www-form-urlencoded;charset=utf-8" },
        body: `q=${encodeURIComponent(text)}`,
      },
    );
    if (response.status === 403 || response.status === 429) {
      throw new Error(
        `Google refuses to translate without a key right now. Try again later, or choose another service ${inSettings}`,
      );
    }
    if (!isOk(response)) refuse("Google", response.status);
    const answer = parse<{ sentences?: { trans?: string }[]; src?: string }>("Google", response);
    return { text: (answer.sentences ?? []).map(({ trans }) => trans ?? "").join(""), from: answer.src ?? null };
  },

  async "google-cloud"(ctx, text, to) {
    const name = SERVICES["google-cloud"];
    const response = await postJson(
      ctx,
      "https://translation.googleapis.com/language/translate/v2",
      { q: [text], target: to, format: "text" },
      { "X-goog-api-key": needKey(name) },
    );
    // Google calls a wrong key a bad request.
    if (response.status === 400 && response.body.includes("API key")) refuse(name, 403);
    if (!isOk(response)) refuse(name, response.status);
    type Answer = { data?: { translations?: { translatedText?: string; detectedSourceLanguage?: string }[] } };
    const found = parse<Answer>(name, response).data?.translations?.[0];
    return { text: found?.translatedText ?? "", from: found?.detectedSourceLanguage ?? null };
  },

  async deepl(ctx, text, to) {
    const key = needKey("DeepL");
    const response = await postJson(
      ctx,
      `https://${key.endsWith(":fx") ? "api-free" : "api"}.deepl.com/v2/translate`,
      { text: [text], target_lang: DEEPL_TARGETS[to] ?? to.toUpperCase() },
      { Authorization: `DeepL-Auth-Key ${key}` },
    );
    if (response.status === 456) throw new Error("You have used up what DeepL translates for you this month");
    if (!isOk(response)) refuse("DeepL", response.status);
    type Answer = { translations?: { text?: string; detected_source_language?: string }[] };
    const found = parse<Answer>("DeepL", response).translations?.[0];
    return { text: found?.text ?? "", from: found?.detected_source_language ?? null };
  },

  async libretranslate(ctx, text, to) {
    const server = String(settings.store.server).trim().replace(/\/+$/, "").replace(/\/translate$/, "");
    if (!/^https?:\/\/\S+$/.test(server)) {
      throw new Error(`Enter the address of your LibreTranslate server ${inSettings}`);
    }
    const key = String(settings.store.key).trim();
    const body = { q: text, source: "auto", target: LIBRE_TARGETS[to] ?? to, format: "text" };
    const response = await postJson(ctx, `${server}/translate`, key ? { ...body, api_key: key } : body);
    if (!isOk(response)) refuse("LibreTranslate", response.status);
    type Answer = { translatedText?: string; detectedLanguage?: { language?: string } };
    const answer = parse<Answer>("LibreTranslate", response);
    return { text: answer.translatedText ?? "", from: answer.detectedLanguage?.language ?? null };
  },
};

const currentService = () => (settings.store.service in SERVICES ? settings.store.service : "google") as ServiceId;

/** Translates `text`, and leaves mentions, links, emojis and code in it alone. */
async function translateText(ctx: SunriseClient, text: string, to: string): Promise<Translation> {
  const service = currentService();
  const ask = async (part: string) => {
    // Half of an emoji cannot be sent.
    const answer = await askService[service](ctx, part.replace(/\p{Surrogate}/gu, ""), to);
    if (!answer.text.trim()) throw new Error(`${SERVICES[service]} sent back no text`);
    return answer;
  };
  const kept = text.match(KEPT) ?? [];
  if (kept.length === 0) return ask(text);

  const pieces = text.split(KEPT);
  const answer = await ask(pieces.map((piece, i) => (i < kept.length ? `${piece}⟦${i}⟧` : piece)).join(""));
  const whole = putBack(answer.text, kept);
  if (whole !== null) return { text: whole, from: answer.from };

  if (pieces.filter((piece) => LETTER.test(piece)).length > MAX_PIECES) {
    throw new Error(`${SERVICES[service]} mixed up the links and mentions in this text`);
  }
  let result = "";
  for (const [i, piece] of pieces.entries()) {
    const [, before, words, after] = /^(\s*)([\s\S]*?)(\s*)$/.exec(piece)!;
    result += before + (LETTER.test(words) ? (await ask(words)).text : words) + after + (kept[i] ?? "");
  }
  return { text: result, from: answer.from };
}

/** Remembers translations while Discord is open. They are never saved. */
export function createTranslator(ctx: SunriseClient) {
  const known = new Map<string, Promise<Translation>>();
  return (text: string, to: string): Promise<Translation> => {
    const key = JSON.stringify([currentService(), settings.store.server, to, text]);
    const running = known.get(key) ?? translateText(ctx, text, to);
    known.delete(key);
    known.set(key, running);
    running.catch(() => known.delete(key));
    if (known.size > 300) known.delete(known.keys().next().value!);
    return running;
  };
}

const BUTTON_ID = "translate-writing";
/** Kept in the plugin's storage. */
const WRITING = "writing";
const ALLOWED = "allowed";

const LANGUAGE_SHAPE =
  "M11 2a1 1 0 1 0-2 0v1H3a1 1 0 0 0 0 2h9.94a8.04 8.04 0 0 1-2.76 5.11l-.14.12-.2-.16a7.9 7.9 0 0 1-2.38-3.4 1 1 0 1 0-1.88.67 9.9 9.9 0 0 0 2.92 4.21l-3.15 2.69a1 1 0 0 0 1.3 1.52l3.4-2.91 1.31 1.08a1 1 0 1 0 1.28-1.53l-1.04-.87c1.9-1.68 3.1-4.02 3.35-6.53H17a1 1 0 1 0 0-2h-6V2ZM22.77 22H20.5l-.99-2.77H14.3L13.3 22h-2.27l4.72-12.42h2.3L22.77 22ZM16.9 11.87l-1.92 5.43h3.85l-1.93-5.43Z";
const OFF_ICON = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="24" height="24"><path fill="#000" fill-rule="evenodd" clip-rule="evenodd" d="${LANGUAGE_SHAPE}"/></svg>`;
/** The same shape cut out of a square. */
const ON_ICON = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="24" height="24"><g transform="translate(3.8 3.8) scale(.68)"><path fill="#000" fill-rule="evenodd" clip-rule="evenodd" d="M-2.7 3.2a5.9 5.9 0 0 1 5.9-5.9h17.6a5.9 5.9 0 0 1 5.9 5.9v17.6a5.9 5.9 0 0 1-5.9 5.9H3.2a5.9 5.9 0 0 1-5.9-5.9V3.2Z${LANGUAGE_SHAPE}"/></g></svg>`;

const SHORT_BREAK = 60_000;
const CONFIRM_TIME = 10_000;
const SLOW = 1200;
const SETTLE = 500;
const MAX_WAITING = 40;
const MAX_STATES = 1000;
const MAX_OLDER = 3000;

interface Message {
  content: string;
  author: string;
}

type State =
  | { kind: "ask" }
  | { kind: "loading" }
  | { kind: "done"; text: string; from: string | null; service: string; source: string }
  | { kind: "same"; from: string }
  | { kind: "failed"; why: string }
  /** Nothing to show, and nothing to translate by itself. */
  | { kind: "hidden" };

const reason = (err: unknown) => (err instanceof Error ? err.message : String(err)).replace(/\.$/, "");

const sentence = (text: string) => text[0].toUpperCase() + text.slice(1);

const note = (text: string, fg = "text-muted"): VNode => ui.text(text, { style: { fg, font_size: 12 } });

const link = (label: string, onClick: () => void): VNode =>
  ui.text(label, {
    onClick,
    style: { fg: "text-link", font_size: 12, flex_shrink: 0, hover: { fg: "interactive-text-hover" } },
  });

const line = (...children: VNode[]): VNode =>
  ui.row({ style: { gap: 8, align_items: "center", flex_wrap: true } }, ...children);

let changed: (key: string) => void = () => {};

export default definePlugin({
  id: "translate",
  name: "Translate",
  version: "1.0.0",
  description: "Translates messages, and what you write before it is sent.",
  authors: ["Sunrise"],
  permissions: [
    "EXTERNAL_FETCH",
    "MESSAGE_SEND",
    "GATEWAY_LISTEN",
    "STORE_READ",
    "UI_SLOTS",
    "STORAGE_KV",
    "COMMANDS",
  ],
  subscribedEvents: ["MESSAGE_UPDATE"],
  settings,

  start(ctx) {
    const translate = createTranslator(ctx);
    const states = new Map<string, State>();
    const waiting: string[] = [];
    /** What was in a chat before Discord started. The store only knows what came in since then. */
    const older = new Map<string, Message>();
    let isRunning = true;
    let isReady = false;
    let isBusy = false;
    let breakUntil = 0;
    let askedAt = -CONFIRM_TIME;
    let offSend: (() => void) | null = null;
    let isButtonShown = false;

    const serviceName = () => {
      const service = currentService();
      return service === "libretranslate" ? "your LibreTranslate server" : SERVICES[service];
    };
    /** The user has to know once for each service who gets the text. */
    const isAllowed = () => (ctx.storage.get<string[]>(ALLOWED) ?? []).includes(currentService());
    const allow = () => {
      if (isAllowed()) return;
      ctx.storage.set(ALLOWED, [...(ctx.storage.get<string[]>(ALLOWED) ?? []), currentService()]);
    };

    const show = (id: string, state: State) => {
      states.delete(id);
      states.set(id, state);
      if (states.size > MAX_STATES) states.delete(states.keys().next().value!);
      translations.refresh(id);
    };

    const translateMessage = async (id: string, text: string, isAuto: boolean) => {
      const loading: State = { kind: "loading" };
      if (isAuto) states.set(id, loading);
      else show(id, loading);
      const to = settings.store.language;
      let state: State;
      try {
        const { text: translated, from } = await translate(text, to);
        const isSame = isLanguage(from, to) || translated.trim() === text.trim();
        if (isSame) state = isAuto ? { kind: "hidden" } : { kind: "same", from: from ?? to };
        else state = { kind: "done", text: translated, from, service: SERVICES[currentService()], source: text };
      } catch (err) {
        if (isAuto) {
          states.delete(id);
          throw err;
        }
        state = { kind: "failed", why: reason(err) };
      }
      // It was hidden or changed in the meantime, or the plugin was turned off.
      if (isRunning && states.get(id) === loading) show(id, state);
    };

    const remember = (messages: LoadedMessage[]) => {
      for (const { id, content, author } of messages) {
        older.delete(id);
        older.set(id, { content, author: author.id });
      }
      for (const id of older.keys()) {
        if (older.size <= MAX_OLDER) break;
        older.delete(id);
      }
    };

    const findMessage = (id: string): Message | null => {
      const live = ctx.store.getMessage(id);
      return live ? { content: live.content, author: String(live.author_id) } : (older.get(id) ?? null);
    };

    const translateNow = (id: string) => {
      const message = findMessage(id);
      if (!message) show(id, { kind: "failed", why: "Sunrise does not know the text of this message" });
      else if (!hasWords(message.content)) show(id, { kind: "failed", why: "There is nothing to translate here" });
      else void translateMessage(id, message.content, false);
    };

    const press = (id: string) => {
      const state = states.get(id);
      if (state && state.kind !== "hidden" && state.kind !== "failed") show(id, { kind: "hidden" });
      else if (isAllowed()) translateNow(id);
      else show(id, { kind: "ask" });
    };

    const workOff = async () => {
      if (isBusy) return;
      isBusy = true;
      try {
        while (isRunning && settings.store.auto && waiting.length > 0) {
          // What came on screen last is what the user is looking at.
          const id = waiting.pop()!;
          const message = states.has(id) ? null : findMessage(id);
          if (message) await translateMessage(id, message.content, true);
        }
      } catch (err) {
        waiting.length = 0;
        breakUntil = Date.now() + SHORT_BREAK;
        ctx.notices.error(`Automatic translation stops for a minute. ${reason(err)}.`, 6000);
        ctx.timers.after(SHORT_BREAK, () => translations.refresh());
      } finally {
        isBusy = false;
      }
    };

    const considerAuto = (id: string) => {
      if (!isReady || !settings.store.auto || !isAllowed() || states.has(id) || waiting.includes(id)) return;
      if (Date.now() < breakUntil) return;
      const message = findMessage(id);
      if (!message || message.author === ctx.store.currentUserId() || !hasWords(message.content)) return;
      waiting.push(id);
      if (waiting.length > MAX_WAITING) waiting.shift();
      void workOff();
    };

    const drawText = (text: string): VNode => {
      const readable = text
        .replace(/<@!?(\d+)>/g, (_, id) => {
          const user = ctx.store.getUser(id);
          return `@${user?.global_name ?? user?.username ?? "someone"}`;
        })
        .replace(/<@&\d+>/g, "@role")
        .replace(/<#(\d+)>/g, (_, id) => `#${ctx.store.getChannel(id)?.name ?? "channel"}`)
        .replace(/<a?(:\w+:)\d+>/g, "$1")
        .replace(/<(\/[^:<>]+):\d+>/g, "$1");
      return /[*_~`|]{2}|`|^\s*(?:[>#-]|\d+\.)\s/m.test(readable)
        ? ui.markdown(readable)
        : ui.text(readable, { style: { fg: "text-default", font_size: 16 } });
    };

    const draw = (id: string): VNode | null => {
      const state = states.get(id);
      const hide = link("Hide", () => show(id, { kind: "hidden" }));
      const box = (...children: VNode[]) => ui.column({ style: { gap: 2, padding: [4, 0] } }, ...children);
      switch (state?.kind) {
        case undefined:
          considerAuto(id);
          return null;
        case "hidden":
          return null;
        case "loading":
          return box(note("Translating…"));
        case "same":
          return box(line(note(`This is already in ${languageName(state.from)}.`), hide));
        case "failed":
          return box(
            line(note(`${state.why}.`, "text-feedback-critical"), link("Try again", () => translateNow(id)), hide),
          );
        case "ask":
          return box(
            note(`${sentence(serviceName())} gets the text of the messages that you translate.`, "text-default"),
            ui.row(
              { style: { gap: 8, padding: [4, 0] } },
              ui.button("Translate", {
                onClick: () => {
                  allow();
                  translateNow(id);
                },
              }),
              ui.button("Cancel", { variant: "secondary", onClick: () => show(id, { kind: "hidden" }) }),
            ),
          );
        case "done": {
          const from = state.from ? ` from ${languageName(state.from)}` : "";
          return box(drawText(state.text), line(note(`Translated${from} by ${state.service}`), hide));
        }
      }
    };

    const translations = ctx.gui.decorate("message-content-", draw);

    // The bar with Discord's buttons that comes up when the mouse is on a message.
    const barButtons = ctx.gui.decorate("msg-bar-", (id) => {
      const message = findMessage(id);
      if (message && !hasWords(message.content)) return null;
      return ui.row(
        {
          tooltip: `Translate into ${languageName(settings.store.language)}`,
          onClick: () => press(id),
          style: {
            width: 28,
            height: 28,
            radius: 6,
            align_items: "center",
            justify_content: "center",
            hover: { bg: "interactive-background-hover" },
          },
        },
        ui.icon("Language", { style: { width: 20, fg: "interactive-text-default" } }),
      );
    });

    const offLoaded = ctx.messages.onLoaded((messages) => {
      remember(messages);
      // They can be on screen already.
      if (settings.store.auto) translations.refresh(messages.map(({ id }) => id));
    });

    const translateOwn = async (message: OutgoingMessage) => {
      if (!hasWords(message.content)) return;
      const to = settings.store.writeLanguage;
      const offSlow = ctx.timers.after(SLOW, () => ctx.notices.info("Translating your message…", 2000));
      try {
        const { text, from } = await translate(message.content, to);
        if (!isLanguage(from, to)) return { ...message, content: text };
      } finally {
        offSlow();
      }
    };

    const isWriting = () => offSend !== null;
    const setWriting = (isOn: boolean) => {
      if (isOn && !offSend) offSend = ctx.messages.onSend(translateOwn);
      if (!isOn) {
        offSend?.();
        offSend = null;
      }
      ctx.storage.set(WRITING, isOn);
      showButton();
    };

    const icons = {
      icon: ctx.gui.registerSvgIcon("translate-off", OFF_ICON),
      activeIcon: ctx.gui.registerSvgIcon("translate-on", ON_ICON),
    };
    const pressButton = () => {
      const language = languageName(settings.store.writeLanguage);
      if (isWriting()) {
        setWriting(false);
        ctx.notices.info("Your messages are sent as you write them", 2500);
      } else if (isAllowed() || Date.now() - askedAt < CONFIRM_TIME) {
        allow();
        setWriting(true);
        ctx.notices.info(`Your messages are translated into ${language} before they are sent`, 3500);
      } else {
        askedAt = Date.now();
        const who = serviceName();
        ctx.notices.warning(`What you write will go to ${who} to be translated. Press again to turn it on.`, CONFIRM_TIME);
      }
    };
    const showButton = () => {
      if (!settings.store.button) {
        if (isButtonShown) ctx.gui.unmountChatbarButton(BUTTON_ID);
        isButtonShown = false;
        return;
      }
      const into = `Translate what you write into ${languageName(settings.store.writeLanguage)}`;
      const tooltip = isWriting() ? `${into}: on` : `${into}: off`;
      const look = { ...icons, id: BUTTON_ID, tooltip, active: isWriting() };
      if (isButtonShown) ctx.gui.updateChatbarButton(look);
      else ctx.gui.mountChatbarButton({ ...look, onClick: pressButton });
      isButtonShown = true;
    };

    const offUpdate = ctx.gateway.on("MESSAGE_UPDATE", (message) => {
      const id = String(message.id);
      if (typeof message.content !== "string") return null;
      const known = older.get(id);
      if (known) older.set(id, { ...known, content: message.content });
      const state = states.get(id);
      if (state?.kind === "done" && message.content !== state.source) {
        states.delete(id);
        translations.refresh(id);
        barButtons.refresh(id);
      }
      return null;
    });

    const offCommand = ctx.commands.register(
      {
        name: "translate",
        description: "Shows a translation that only you can see.",
        options: [{ name: "text", description: "What to translate", option_type: "String", required: true }],
      },
      (_invocation, args) => {
        const text = String(args.text ?? "").trim();
        if (!isAllowed()) {
          allow();
          ctx.notices.warning(`${sentence(serviceName())} gets what you translate. Send the command again to go on.`, 6000);
          return { ok: false, reply_text: null, send_content: null };
        }
        translate(text, settings.store.language).then(
          (translation) => ctx.notices.info(translation.text, 10_000),
          (err) => ctx.notices.error(`${reason(err)}.`, 6000),
        );
        return { ok: true, reply_text: null, send_content: null };
      },
    );

    // Plugins start with the settings they come with, and get the saved ones one by one right after
    // that. Until all are here, it is not clear which service the user has chosen.
    ctx.timers.after(SETTLE, () => {
      isReady = true;
      remember(ctx.messages.loaded().filter(({ id }) => !older.has(id)));
      setWriting(settings.store.button && ctx.storage.get<boolean>(WRITING) === true && isAllowed());
      translations.refresh();
    });

    changed = (key) => {
      if (key === "key" || !isReady) return;
      if (key === "button" && !settings.store.button) setWriting(false);
      if (key === "button" || key === "writeLanguage") showButton();
      if (key === "auto" || key === "service") {
        breakUntil = 0;
        if (settings.store.auto && !isAllowed()) {
          allow();
          ctx.notices.warning(`Every message you see now goes to ${serviceName()}, except your own.`, 6000);
        } else if (key === "service" && isWriting() && !isAllowed()) {
          setWriting(false);
        }
      }
      if (key === "language" || key === "auto" || key === "service") {
        waiting.length = 0;
        states.clear();
        translations.refresh();
        barButtons.refresh();
      }
    };

    return () => {
      isRunning = false;
      changed = () => {};
      offSend?.();
      offUpdate();
      offLoaded();
      offCommand();
      translations.stop();
      barButtons.stop();
      if (isButtonShown) ctx.gui.unmountChatbarButton(BUTTON_ID);
    };
  },

  onSettingChange: (key) => changed(key),
});
