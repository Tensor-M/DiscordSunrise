import {
  OptionType,
  definePlugin,
  definePluginSettings,
  ui,
  type Decorator,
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
  hr: "Croatian",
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
  place: {
    type: OptionType.SELECT,
    title: "Translate button on messages",
    description: "When you point at a message. The menu also opens with a right-click.",
    default: "bar",
    options: [
      { label: "To the left of the three dots", value: "bar", default: true },
      { label: "In the menu of the three dots", value: "menu" },
    ],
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
  from: string | null;
}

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

export function isLanguage(from: string | null, to: string): boolean {
  if (!from || baseLanguage(from) !== baseLanguage(to)) return false;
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

const MAX_TOTAL_FETCHES = 7;
const MAX_AUTO_FETCHES = 4;
const MAX_AUTO_GOOGLE_FETCHES = 3;
const MAX_AUTO_BATCH_WORKERS = 2;
const MAX_BATCH_ITEMS = 20;
const MAX_BATCH_CHARS = 12_000;

class TranslationCancelledError extends Error {
  constructor() {
    super("Translation cancelled");
    this.name = "TranslationCancelledError";
  }
}

const isCancelled = (err: unknown) => err instanceof TranslationCancelledError;

function assertActive(limit?: FetchLimitOptions): void {
  if (limit?.isActive && !limit.isActive()) {
    throw new TranslationCancelledError();
  }
}

interface FetchLimitOptions {
  auto?: boolean;
  autoLimit?: number;
  mount?: symbol;
  isActive?: () => boolean;
}

interface FetchLimiter {
  run<T>(task: () => Promise<T>, options?: FetchLimitOptions): Promise<T>;
  cancelMount(mount: symbol): void;
  pruneInactive(): void;
}

interface QueuedFetch {
  mount?: symbol;
  isActive?: () => boolean;
  start: () => void;
  cancel: () => void;
}

interface QueuedAutoFetch extends QueuedFetch {
  autoLimit: number;
}

function createFetchLimiter(): FetchLimiter {
  let totalInFlight = 0;
  let autoInFlight = 0;
  const interactiveQueue: QueuedFetch[] = [];
  const autoQueue: QueuedAutoFetch[] = [];

  const dropFrom = <E extends QueuedFetch>(queue: E[], shouldDrop: (entry: E) => boolean) => {
    const dropped: E[] = [];
    for (let i = queue.length - 1; i >= 0; i--) {
      if (shouldDrop(queue[i])) {
        dropped.push(queue[i]);
        queue.splice(i, 1);
      }
    }
    for (let i = dropped.length - 1; i >= 0; i--) {
      dropped[i].cancel();
    }
  };

  const pump = () => {
    while (totalInFlight < MAX_TOTAL_FETCHES && interactiveQueue.length > 0) {
      const next = interactiveQueue.shift()!;
      if (next.isActive && !next.isActive()) {
        next.cancel();
        continue;
      }
      totalInFlight++;
      next.start();
    }
    if (interactiveQueue.length > 0) return;
    for (let i = 0; i < autoQueue.length && totalInFlight < MAX_TOTAL_FETCHES; ) {
      const entry = autoQueue[i];
      if (entry.isActive && !entry.isActive()) {
        autoQueue.splice(i, 1);
        entry.cancel();
        continue;
      }
      if (autoInFlight < entry.autoLimit) {
        autoQueue.splice(i, 1);
        totalInFlight++;
        autoInFlight++;
        entry.start();
      } else {
        i++;
      }
    }
  };

  return {
    run<T>(task: () => Promise<T>, options: FetchLimitOptions = {}): Promise<T> {
      if (options.isActive && !options.isActive()) {
        return Promise.reject(new TranslationCancelledError());
      }
      const isAuto = options.auto === true;
      const autoLimit = Math.min(options.autoLimit ?? MAX_AUTO_FETCHES, MAX_AUTO_FETCHES);
      const execute = (): Promise<T> => {
        let promise: Promise<T>;
        try {
          promise = task();
        } catch (err) {
          totalInFlight--;
          if (isAuto) autoInFlight--;
          pump();
          return Promise.reject(err);
        }
        return promise.finally(() => {
          totalInFlight--;
          if (isAuto) autoInFlight--;
          pump();
        });
      };

      if (!isAuto) {
        if (totalInFlight < MAX_TOTAL_FETCHES) {
          totalInFlight++;
          return execute();
        }
        return new Promise<T>((resolve, reject) => {
          interactiveQueue.push({
            mount: options.mount,
            isActive: options.isActive,
            start: () => {
              execute().then(resolve, reject);
            },
            cancel: () => {
              reject(new TranslationCancelledError());
            },
          });
        });
      }

      if (totalInFlight < MAX_TOTAL_FETCHES && autoInFlight < autoLimit && interactiveQueue.length === 0) {
        totalInFlight++;
        autoInFlight++;
        return execute();
      }
      return new Promise<T>((resolve, reject) => {
        autoQueue.push({
          autoLimit,
          mount: options.mount,
          isActive: options.isActive,
          start: () => {
            execute().then(resolve, reject);
          },
          cancel: () => {
            reject(new TranslationCancelledError());
          },
        });
      });
    },

    cancelMount(mount: symbol): void {
      dropFrom(interactiveQueue, (entry) => entry.mount === mount);
      dropFrom(autoQueue, (entry) => entry.mount === mount);
      pump();
    },

    pruneInactive(): void {
      dropFrom(interactiveQueue, (entry) => Boolean(entry.isActive && !entry.isActive()));
      dropFrom(autoQueue, (entry) => Boolean(entry.isActive && !entry.isActive()));
      pump();
    },
  };
}

const fetchLimiters = new WeakMap<SunriseClient, FetchLimiter>();
function getFetchLimiter(ctx: SunriseClient): FetchLimiter {
  let limiter = fetchLimiters.get(ctx);
  if (!limiter) {
    limiter = createFetchLimiter();
    fetchLimiters.set(ctx, limiter);
  }
  return limiter;
}

function limitedFetch(
  ctx: SunriseClient,
  url: string,
  init: Parameters<SunriseClient["fetch"]>[1],
  limit?: FetchLimitOptions,
): Promise<FetchResponse> {
  return getFetchLimiter(ctx).run(() => ctx.fetch(url, init), limit);
}

function postJson(
  ctx: SunriseClient,
  url: string,
  body: unknown,
  headers: Record<string, string> = {},
  limit?: FetchLimitOptions,
) {
  return limitedFetch(
    ctx,
    url,
    {
      method: "POST",
      headers: { "Content-Type": "application/json", ...headers },
      body: JSON.stringify(body),
    },
    limit,
  );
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

type Ask = (ctx: SunriseClient, text: string, to: string, limit?: FetchLimitOptions) => Promise<Translation>;
type AskBatch = (ctx: SunriseClient, texts: string[], to: string, limit?: FetchLimitOptions) => Promise<Translation[]>;

const askBatchService: Partial<Record<ServiceId, AskBatch>> = {
  async "google-cloud"(ctx, texts, to, limit) {
    if (texts.length === 0) return [];
    const name = SERVICES["google-cloud"];
    const response = await postJson(
      ctx,
      "https://translation.googleapis.com/language/translate/v2",
      { q: texts, target: to, format: "text" },
      { "X-goog-api-key": needKey(name) },
      limit,
    );
    if (response.status === 400 && response.body.includes("API key")) refuse(name, 403);
    if (!isOk(response)) refuse(name, response.status);
    type Answer = { data?: { translations?: { translatedText?: string; detectedSourceLanguage?: string }[] } };
    const list = parse<Answer>(name, response).data?.translations;
    if (!Array.isArray(list)) {
      throw new Error(`${name} sent an answer that makes no sense (${response.status})`);
    }
    if (list.length !== texts.length) {
      if (texts.length === 1 && list.length === 0) return [{ text: "", from: null }];
      throw new Error(`${name} sent an answer that makes no sense (${response.status})`);
    }
    return list.map((found) => ({
      text: found?.translatedText ?? "",
      from: found?.detectedSourceLanguage ?? null,
    }));
  },

  async deepl(ctx, texts, to, limit) {
    if (texts.length === 0) return [];
    const key = needKey("DeepL");
    const response = await postJson(
      ctx,
      `https://${key.endsWith(":fx") ? "api-free" : "api"}.deepl.com/v2/translate`,
      { text: texts, target_lang: DEEPL_TARGETS[to] ?? to.toUpperCase() },
      { Authorization: `DeepL-Auth-Key ${key}` },
      limit,
    );
    if (response.status === 456) throw new Error("You have used up what DeepL translates for you this month");
    if (!isOk(response)) refuse("DeepL", response.status);
    type Answer = { translations?: { text?: string; detected_source_language?: string }[] };
    const list = parse<Answer>("DeepL", response).translations;
    if (!Array.isArray(list)) {
      throw new Error(`DeepL sent an answer that makes no sense (${response.status})`);
    }
    if (list.length !== texts.length) {
      if (texts.length === 1 && list.length === 0) return [{ text: "", from: null }];
      throw new Error(`DeepL sent an answer that makes no sense (${response.status})`);
    }
    return list.map((found) => ({
      text: found?.text ?? "",
      from: found?.detected_source_language ?? null,
    }));
  },
};

const askService: Record<ServiceId, Ask> = {
  async google(ctx, text, to, limit) {
    const response = await limitedFetch(
      ctx,
      `https://translate.googleapis.com/translate_a/single?client=gtx&dt=t&dj=1&sl=auto&tl=${to}`,
      {
        method: "POST",
        headers: { "Content-Type": "application/x-www-form-urlencoded;charset=utf-8" },
        body: `q=${encodeURIComponent(text)}`,
      },
      limit,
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

  async "google-cloud"(ctx, text, to, limit) {
    const [found] = await askBatchService["google-cloud"]!(ctx, [text], to, limit);
    return found ?? { text: "", from: null };
  },

  async deepl(ctx, text, to, limit) {
    const [found] = await askBatchService.deepl!(ctx, [text], to, limit);
    return found ?? { text: "", from: null };
  },

  async libretranslate(ctx, text, to, limit) {
    const server = String(settings.store.server).trim().replace(/\/+$/, "").replace(/\/translate$/, "");
    if (!/^https?:\/\/\S+$/.test(server)) {
      throw new Error(`Enter the address of your LibreTranslate server ${inSettings}`);
    }
    const key = String(settings.store.key).trim();
    const body = { q: text, source: "auto", target: LIBRE_TARGETS[to] ?? to, format: "text" };
    const response = await postJson(ctx, `${server}/translate`, key ? { ...body, api_key: key } : body, {}, limit);
    if (!isOk(response)) refuse("LibreTranslate", response.status);
    type Answer = { translatedText?: string; detectedLanguage?: { language?: string } };
    const answer = parse<Answer>("LibreTranslate", response);
    return { text: answer.translatedText ?? "", from: answer.detectedLanguage?.language ?? null };
  },
};

const currentService = () => (settings.store.service in SERVICES ? settings.store.service : "google") as ServiceId;

const stripSurrogates = (text: string) => text.replace(/\p{Surrogate}/gu, "");

function chunkBatch<T>(items: T[], lengthOf: (item: T) => number): T[][] {
  const chunks: T[][] = [];
  let current: T[] = [];
  let chars = 0;
  for (const item of items) {
    const len = lengthOf(item);
    if (current.length > 0 && (current.length >= MAX_BATCH_ITEMS || chars + len > MAX_BATCH_CHARS)) {
      chunks.push(current);
      current = [];
      chars = 0;
    }
    current.push(item);
    chars += len;
  }
  if (current.length > 0) chunks.push(current);
  return chunks;
}

async function runBounded<T, R>(items: T[], concurrency: number, fn: (item: T, index: number) => Promise<R>): Promise<R[]> {
  const results = new Array<R>(items.length);
  let nextIndex = 0;
  const workerCount = Math.min(concurrency, items.length);
  await Promise.all(
    Array.from({ length: workerCount }, async () => {
      while (true) {
        const idx = nextIndex++;
        if (idx >= items.length) return;
        results[idx] = await fn(items[idx], idx);
      }
    }),
  );
  return results;
}

interface PreparedText {
  kept: string[];
  pieces: string[];
  payload: string;
}

function prepareText(text: string): PreparedText {
  const kept: string[] = [];
  const pieces: string[] = [];
  let end = 0;
  const masked = text.replace(KEPT, (found: string, at: number) => {
    pieces.push(text.slice(end, at));
    end = at + found.length;
    return `⟦${kept.push(found) - 1}⟧`;
  });
  pieces.push(text.slice(end));
  return { kept, pieces, payload: stripSurrogates(masked) };
}

async function recoverPieces(
  ctx: SunriseClient,
  service: ServiceId,
  pieces: string[],
  kept: string[],
  from: string | null,
  to: string,
  limit?: FetchLimitOptions,
): Promise<Translation> {
  assertActive(limit);
  const parts = pieces.map((piece) => {
    const [, before, words, after] = /^(\s*)([\s\S]*?)(\s*)$/.exec(piece)!;
    return { before, words, after, hasLetters: LETTER.test(words) };
  });
  const wordIndices = parts.flatMap((part, i) => (part.hasLetters ? [i] : []));
  if (wordIndices.length > MAX_PIECES) {
    throw new Error(`${SERVICES[service]} mixed up the links and mentions in this text`);
  }

  const translatedByIndex = new Map<number, string>();
  if (wordIndices.length > 0) {
    const wordTexts = wordIndices.map((i) => stripSurrogates(parts[i].words));
    const askBatch = askBatchService[service];
    let answers: Translation[];
    if (askBatch) {
      answers = [];
      for (const chunk of chunkBatch(wordTexts, (s) => s.length)) {
        assertActive(limit);
        const chunkAnswers = await askBatch(ctx, chunk, to, limit);
        for (const ans of chunkAnswers) {
          if (!ans.text.trim()) throw new Error(`${SERVICES[service]} sent back no text`);
          answers.push(ans);
        }
      }
    } else {
      const cap = service === "google" ? MAX_AUTO_GOOGLE_FETCHES : MAX_AUTO_FETCHES;
      answers = await runBounded(wordTexts, cap, async (words) => {
        assertActive(limit);
        const ans = await askService[service](ctx, words, to, limit);
        if (!ans.text.trim()) throw new Error(`${SERVICES[service]} sent back no text`);
        return ans;
      });
    }
    wordIndices.forEach((pieceIdx, k) => {
      translatedByIndex.set(pieceIdx, answers[k].text);
    });
  }

  let result = "";
  for (let i = 0; i < parts.length; i++) {
    const { before, words, after } = parts[i];
    result += before + (translatedByIndex.get(i) ?? words) + after + (kept[i] ?? "");
  }
  return { text: result, from };
}

async function translateText(
  ctx: SunriseClient,
  text: string,
  to: string,
  service: ServiceId = currentService(),
  limit?: FetchLimitOptions,
): Promise<Translation> {
  const ask = async (part: string) => {
    const answer = await askService[service](ctx, stripSurrogates(part), to, limit);
    if (!answer.text.trim()) throw new Error(`${SERVICES[service]} sent back no text`);
    return answer;
  };
  const { kept, pieces, payload } = prepareText(text);
  if (kept.length === 0) return ask(text);

  const answer = await ask(payload);
  const whole = putBack(answer.text, kept);
  if (whole !== null) return { text: whole, from: answer.from };

  assertActive(limit);
  return recoverPieces(ctx, service, pieces, kept, answer.from, to, limit);
}

interface InternalTranslator {
  translate: (text: string, to: string, limit?: FetchLimitOptions) => Promise<Translation>;
  translateBatch: (
    texts: string[],
    to: string,
    service: ServiceId,
    limit?: FetchLimitOptions,
  ) => Promise<Translation>[];
}

function createInternalTranslator(ctx: SunriseClient): InternalTranslator {
  const known = new Map<string, Promise<Translation>>();

  const cacheKey = (service: ServiceId, to: string, text: string) =>
    JSON.stringify([service, settings.store.server, to, text]);

  const rememberPromise = (key: string, promise: Promise<Translation>) => {
    known.delete(key);
    known.set(key, promise);
    promise.catch(() => {
      if (known.get(key) === promise) known.delete(key);
    });
    if (known.size > 300) known.delete(known.keys().next().value!);
    return promise;
  };

  const translate = (text: string, to: string, limit?: FetchLimitOptions): Promise<Translation> => {
    const service = currentService();
    const key = cacheKey(service, to, text);
    const existing = known.get(key);
    if (existing) return rememberPromise(key, existing);
    return rememberPromise(key, translateText(ctx, text, to, service, limit));
  };

  const translateBatch = (
    texts: string[],
    to: string,
    service: ServiceId,
    limit?: FetchLimitOptions,
  ): Promise<Translation>[] => {
    const askBatch = askBatchService[service];
    if (!askBatch) {
      return texts.map((text) => {
        const key = cacheKey(service, to, text);
        const existing = known.get(key);
        if (existing) return rememberPromise(key, existing);
        return rememberPromise(key, translateText(ctx, text, to, service, limit));
      });
    }

    const results: Promise<Translation>[] = new Array(texts.length);
    const uncached: {
      text: string;
      prepared: PreparedText;
      resolve: (value: Translation) => void;
      reject: (err: unknown) => void;
    }[] = [];

    for (let i = 0; i < texts.length; i++) {
      const text = texts[i];
      const key = cacheKey(service, to, text);
      const existing = known.get(key);
      if (existing) {
        results[i] = rememberPromise(key, existing);
        continue;
      }
      let resolve!: (value: Translation) => void;
      let reject!: (err: unknown) => void;
      const promise = new Promise<Translation>((res, rej) => {
        resolve = res;
        reject = rej;
      });
      results[i] = rememberPromise(key, promise);
      uncached.push({ text, prepared: prepareText(text), resolve, reject });
    }

    if (uncached.length > 0) {
      const chunks = chunkBatch(uncached, (item) => item.prepared.payload.length);
      for (const chunk of chunks) {
        const payloads = chunk.map((item) => item.prepared.payload);
        askBatch(ctx, payloads, to, limit).then(
          (answers) => {
            for (let i = 0; i < chunk.length; i++) {
              const item = chunk[i];
              const answer = answers[i];
              if (!answer || !answer.text.trim()) {
                item.reject(new Error(`${SERVICES[service]} sent back no text`));
                continue;
              }
              const { kept, pieces } = item.prepared;
              if (kept.length === 0) {
                item.resolve(answer);
                continue;
              }
              const whole = putBack(answer.text, kept);
              if (whole !== null) {
                item.resolve({ text: whole, from: answer.from });
                continue;
              }
              if (limit?.isActive && !limit.isActive()) {
                item.reject(new TranslationCancelledError());
                continue;
              }
              recoverPieces(ctx, service, pieces, kept, answer.from, to, limit).then(item.resolve, item.reject);
            }
          },
          (err) => {
            for (const item of chunk) item.reject(err);
          },
        );
      }
    }

    return results;
  };

  return { translate, translateBatch };
}

export function createTranslator(ctx: SunriseClient) {
  const { translate } = createInternalTranslator(ctx);
  return (text: string, to: string): Promise<Translation> => translate(text, to);
}

const BUTTON_ID = "translate-writing";
const WRITING = "writing";

const LANGUAGE_SHAPE =
  "M11 2a1 1 0 1 0-2 0v1H3a1 1 0 0 0 0 2h9.94a8.04 8.04 0 0 1-2.76 5.11l-.14.12-.2-.16a7.9 7.9 0 0 1-2.38-3.4 1 1 0 1 0-1.88.67 9.9 9.9 0 0 0 2.92 4.21l-3.15 2.69a1 1 0 0 0 1.3 1.52l3.4-2.91 1.31 1.08a1 1 0 1 0 1.28-1.53l-1.04-.87c1.9-1.68 3.1-4.02 3.35-6.53H17a1 1 0 1 0 0-2h-6V2ZM22.77 22H20.5l-.99-2.77H14.3L13.3 22h-2.27l4.72-12.42h2.3L22.77 22ZM16.9 11.87l-1.92 5.43h3.85l-1.93-5.43Z";
const OFF_ICON = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="24" height="24"><path fill="#000" fill-rule="evenodd" clip-rule="evenodd" d="${LANGUAGE_SHAPE}"/></svg>`;
const ON_ICON = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="24" height="24"><g transform="translate(3.8 3.8) scale(.68)"><path fill="#000" fill-rule="evenodd" clip-rule="evenodd" d="M-2.7 3.2a5.9 5.9 0 0 1 5.9-5.9h17.6a5.9 5.9 0 0 1 5.9 5.9v17.6a5.9 5.9 0 0 1-5.9 5.9H3.2a5.9 5.9 0 0 1-5.9-5.9V3.2Z${LANGUAGE_SHAPE}"/></g></svg>`;

const SHORT_BREAK = 60_000;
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
  | { kind: "loading" }
  | { kind: "done"; text: string; from: string | null; service: string; source: string }
  | { kind: "same"; from: string }
  | { kind: "failed"; why: string; to?: string }
  | { kind: "hidden" };

const reason = (err: unknown) => (err instanceof Error ? err.message : String(err)).replace(/\.$/, "");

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
  version: "1.1.1",
  description:
    "Translates messages, and what you write before it is sent. The text goes to the service you choose, Google by default.",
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
    const mount = Symbol("translate-mount");
    const { translate, translateBatch } = createInternalTranslator(ctx);
    const states = new Map<string, State>();
    const waiting: string[] = [];
    const older = new Map<string, Message>();
    let isRunning = true;
    const interactiveLimit: FetchLimitOptions = { mount, isActive: () => isRunning };
    let isReady = false;
    let settle = () => {};
    const settled = new Promise<void>((resolve) => (settle = resolve));
    let isBusy = false;
    let generation = 0;
    let breakUntil = 0;
    let offBreak: (() => void) | null = null;
    const slowTimers = new Set<() => void>();
    let offSend: (() => void) | null = null;
    let isButtonShown = false;

    const show = (id: string, state: State) => {
      states.delete(id);
      states.set(id, state);
      if (states.size > MAX_STATES) states.delete(states.keys().next().value!);
      translations.refresh(id);
    };

    const applyTranslation = (
      id: string,
      loading: State,
      text: string,
      isAuto: boolean,
      to: string,
      service: ServiceId,
      result: Translation,
    ) => {
      const isSame = isLanguage(result.from, to) || result.text.trim() === text.trim();
      const state: State = isSame
        ? isAuto
          ? { kind: "hidden" }
          : { kind: "same", from: result.from ?? to }
        : { kind: "done", text: result.text, from: result.from, service: SERVICES[service], source: text };
      if (isRunning && states.get(id) === loading) show(id, state);
    };

    const translateMessage = async (
      id: string,
      text: string,
      isAuto: boolean,
      to: string,
      limit: FetchLimitOptions = interactiveLimit,
    ) => {
      const loading: State = { kind: "loading" };
      if (isAuto) states.set(id, loading);
      else show(id, loading);
      const service = currentService();
      try {
        const result = await translate(text, to, limit);
        applyTranslation(id, loading, text, isAuto, to, service, result);
      } catch (err) {
        if (isAuto) {
          if (states.get(id) === loading) states.delete(id);
          throw err;
        }
        const state: State = { kind: "failed", why: reason(err), to };
        if (isRunning && states.get(id) === loading) show(id, state);
      }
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

    const translateNow = (id: string, to: string = settings.store.language) => {
      const message = findMessage(id);
      if (!message) show(id, { kind: "failed", why: "Sunrise does not know the text of this message" });
      else if (!hasWords(message.content)) show(id, { kind: "failed", why: "There is nothing to translate here" });
      else void translateMessage(id, message.content, false, to);
    };

    const press = (id: string) => {
      const state = states.get(id);
      if (state && state.kind !== "hidden" && state.kind !== "failed") show(id, { kind: "hidden" });
      else translateNow(id);
    };

    const pressMenu = (id: string, language: string | null) => {
      if (language === null) press(id);
      else translateNow(id, language in LANGUAGES ? language : baseLanguage(language));
    };

    const popNextPending = (): { id: string; content: string } | null => {
      while (waiting.length > 0) {
        const id = waiting.pop()!;
        const message = states.has(id) ? null : findMessage(id);
        if (message) return { id, content: message.content };
      }
      return null;
    };

    const popBatchPending = (): { id: string; content: string }[] => {
      const batch: { id: string; content: string }[] = [];
      let chars = 0;
      while (waiting.length > 0 && batch.length < MAX_BATCH_ITEMS) {
        const id = waiting[waiting.length - 1];
        if (states.has(id)) {
          waiting.pop();
          continue;
        }
        const message = findMessage(id);
        if (!message) {
          waiting.pop();
          continue;
        }
        const len = message.content.length;
        if (batch.length > 0 && chars + len > MAX_BATCH_CHARS) break;
        waiting.pop();
        batch.push({ id, content: message.content });
        chars += len;
      }
      return batch;
    };

    const workOff = async () => {
      if (isBusy) return;
      isBusy = true;
      const runGen = generation;
      const shouldContinue = () => isRunning && settings.store.auto && generation === runGen;
      const autoLimitFor = (service: ServiceId) =>
        service === "google" ? MAX_AUTO_GOOGLE_FETCHES : MAX_AUTO_FETCHES;
      const autoLimitOptions = (autoLimit: number): FetchLimitOptions => ({
        auto: true,
        autoLimit,
        mount,
        isActive: () => isRunning && generation === runGen,
      });

      const handleAutoError = (err: unknown) => {
        if (!isRunning || generation !== runGen) return;
        waiting.length = 0;
        breakUntil = Date.now() + SHORT_BREAK;
        ctx.notices.error(`Automatic translation stops for a minute. ${reason(err)}.`, 6000);
        offBreak?.();
        offBreak = ctx.timers.after(SHORT_BREAK, () => {
          offBreak = null;
          if (isRunning) translations.refresh();
        });
      };

      try {
        // Cold-start single-request probe before ramping up to batching or concurrency.
        if (shouldContinue() && waiting.length > 0) {
          const first = popNextPending();
          if (first) {
            const service = currentService();
            await translateMessage(
              first.id,
              first.content,
              true,
              settings.store.language,
              autoLimitOptions(autoLimitFor(service)),
            );
          }
        }

        while (shouldContinue() && waiting.length > 0) {
          const service = currentService();
          const to = settings.store.language;
          const isBatchService = Boolean(askBatchService[service]);
          const autoLimit = autoLimitFor(service);
          let failed = false;
          let firstError: unknown = null;

          const recordFailure = (err: unknown) => {
            if (!failed) {
              failed = true;
              firstError = err;
            }
            if (generation === runGen) waiting.length = 0;
          };

          if (isBatchService) {
            const workerCount = Math.min(MAX_AUTO_BATCH_WORKERS, Math.max(1, waiting.length));
            await Promise.all(
              Array.from({ length: workerCount }, async () => {
                while (shouldContinue() && !failed && currentService() === service && settings.store.language === to) {
                  const batch = popBatchPending();
                  if (batch.length === 0) return;
                  const loadings = batch.map(({ id }) => {
                    const loading: State = { kind: "loading" };
                    states.set(id, loading);
                    return loading;
                  });
                  const promises = translateBatch(
                    batch.map((item) => item.content),
                    to,
                    service,
                    autoLimitOptions(autoLimit),
                  );
                  await Promise.all(
                    promises.map((promise, idx) =>
                      promise.then(
                        (result) => {
                          applyTranslation(batch[idx].id, loadings[idx], batch[idx].content, true, to, service, result);
                        },
                        (err) => {
                          if (states.get(batch[idx].id) === loadings[idx]) states.delete(batch[idx].id);
                          recordFailure(err);
                        },
                      ),
                    ),
                  );
                }
              }),
            );
          } else {
            const workerCount = Math.min(autoLimit, Math.max(1, waiting.length));
            await Promise.all(
              Array.from({ length: workerCount }, async () => {
                while (shouldContinue() && !failed && currentService() === service && settings.store.language === to) {
                  const next = popNextPending();
                  if (!next) return;
                  try {
                    await translateMessage(next.id, next.content, true, to, autoLimitOptions(autoLimit));
                  } catch (err) {
                    recordFailure(err);
                  }
                }
              }),
            );
          }

          if (failed) throw firstError;
        }
      } catch (err) {
        handleAutoError(err);
      } finally {
        isBusy = false;
        if (isRunning && generation !== runGen) void workOff();
      }
    };

    const considerAuto = (id: string) => {
      if (!isReady || !settings.store.auto || states.has(id) || waiting.includes(id)) return;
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
            line(note(`${state.why}.`, "text-feedback-critical"), link("Try again", () => translateNow(id, state.to)), hide),
          );
        case "done": {
          const from = state.from ? ` from ${languageName(state.from)}` : "";
          return box(drawText(state.text), line(note(`Translated${from} by ${state.service}`), hide));
        }
      }
    };

    const translations = ctx.gui.decorate("message-content-", draw);

    const drawBarButton = (id: string): VNode | null => {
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
    };
    let barButtons: Decorator | null = null;
    let offMenu: (() => void) | null = null;
    const showOnMessages = () => {
      barButtons?.stop();
      offMenu?.();
      // Sunrise 0.3.0 has no showMenuTranslate.
      offMenu = (settings.store.place === "menu" && ctx.gui.showMenuTranslate?.(pressMenu)) || null;
      const without = offMenu ? "more" : undefined;
      barButtons = ctx.gui.decorate("msg-bar-", drawBarButton, { before: ["more", "delete"], without });
    };
    showOnMessages();

    const offLoaded = ctx.messages.onLoaded((messages) => {
      remember(messages);
      if (settings.store.auto) translations.refresh(messages.map(({ id }) => id));
    });

    const isWriting = () => offSend !== null;
    const translateOwn = async (message: OutgoingMessage) => {
      await settled;
      if (!isRunning || !isWriting() || !hasWords(message.content)) return;
      const to = settings.store.writeLanguage;
      const offSlow = ctx.timers.after(SLOW, () => {
        slowTimers.delete(offSlow);
        if (isRunning) ctx.notices.info("Translating your message…", 2000);
      });
      slowTimers.add(offSlow);
      try {
        const { text, from } = await translate(message.content, to, interactiveLimit);
        if (!isRunning) return;
        if (!isLanguage(from, to)) return { ...message, content: text };
      } catch (err) {
        if (isCancelled(err)) return;
        throw err;
      } finally {
        slowTimers.delete(offSlow);
        offSlow();
      }
    };

    const listen = () => {
      try {
        offSend ??= ctx.messages.onSend(translateOwn);
      } catch (err) {
        ctx.notices.error(`${reason(err)}.`, 6000);
      }
    };
    const setWriting = (isOn: boolean) => {
      if (isOn) listen();
      else {
        offSend?.();
        offSend = null;
      }
      ctx.storage.set(WRITING, isWriting());
      showButton();
    };

    const icons = {
      icon: ctx.gui.registerSvgIcon("translate-off", OFF_ICON),
      activeIcon: ctx.gui.registerSvgIcon("translate-on", ON_ICON),
    };
    const pressButton = () => {
      const wasWriting = isWriting();
      setWriting(!wasWriting);
      if (wasWriting) {
        ctx.notices.info("Your messages are sent as you write them", 2500);
      } else if (isWriting()) {
        const language = languageName(settings.store.writeLanguage);
        ctx.notices.info(`Your messages are translated into ${language} before they are sent`, 3500);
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
        barButtons?.refresh(id);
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
        translate(text, settings.store.language, interactiveLimit).then(
          (translation) => {
            if (isRunning) ctx.notices.info(translation.text, 10_000);
          },
          (err) => {
            if (isRunning) ctx.notices.error(`${reason(err)}.`, 6000);
          },
        );
        return { ok: true, reply_text: null, send_content: null };
      },
    );

    if (ctx.storage.get<boolean>(WRITING) === true) listen();
    const offSettle = ctx.timers.after(SETTLE, () => {
      if (!isRunning) return;
      isReady = true;
      remember(ctx.messages.loaded().filter(({ id }) => !older.has(id)));
      setWriting(settings.store.button && isWriting());
      if (settings.store.place === "menu") showOnMessages();
      settle();
      translations.refresh();
    });

    changed = (key) => {
      if (key === "key" || !isReady) return;
      if (key === "button" && !settings.store.button) setWriting(false);
      if (key === "button" || key === "writeLanguage") showButton();
      if (key === "place") showOnMessages();
      if (key === "auto" || key === "service") breakUntil = 0;
      if (key === "language" || key === "auto" || key === "service") {
        generation++;
        waiting.length = 0;
        states.clear();
        getFetchLimiter(ctx).pruneInactive();
        translations.refresh();
        barButtons?.refresh();
      }
    };

    return () => {
      isRunning = false;
      generation++;
      changed = () => {};
      getFetchLimiter(ctx).cancelMount(mount);
      offSettle();
      offBreak?.();
      offBreak = null;
      for (const cancel of slowTimers) cancel();
      slowTimers.clear();
      settle();
      offSend?.();
      offSend = null;
      offUpdate();
      offLoaded();
      offCommand();
      translations.stop();
      barButtons?.stop();
      offMenu?.();
      if (isButtonShown) {
        ctx.gui.unmountChatbarButton(BUTTON_ID);
        isButtonShown = false;
      }
    };
  },

  onSettingChange: (key) => changed(key),
});
