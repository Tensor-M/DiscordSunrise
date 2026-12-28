import { afterEach, describe, expect, test } from "bun:test";
import type { UiNode } from "@sunrise/sdk";
import translate, { hasWords, isLanguage, languageName, settings } from "../builtin/translate.ts";
import { createMockHost } from "./mock-host.ts";

type Host = ReturnType<typeof createMockHost>;

const ME = "100000000000000001";
const FRIEND = "100000000000000002";
const HELLO = "300000000000000001";
const OWN = "300000000000000002";
const LINK_ONLY = "300000000000000003";

let host: Host;

function addMessage(id: string, content: string, author = FRIEND) {
  host.state.messages.set(id, {
    id,
    channel_id: "200",
    guild_id: "300",
    author_id: author,
    content,
    timestamp: "2026-12-20T00:00:00Z",
    edited_timestamp: null,
    message_type: 0,
    referenced_message_id: null,
    attachments_json: "[]",
    embeds_json: "[]",
    deleted: false,
    received_at_ms: 1,
  });
}

const json = (value: unknown, status = 200) => ({ status, headers: {}, body: JSON.stringify(value) });
const sentText = (body: string) => decodeURIComponent(body.replace(/^q=/, ""));

function answerLikeGoogle(from = "de") {
  host.state.fetchResponder = (_url, { body }) =>
    json({ sentences: [{ trans: sentText(body).toUpperCase() }], src: from });
}

function start(values: Record<string, unknown> = {}) {
  host = createMockHost("translate");
  host.state.currentUserId = ME;
  settings.reset();
  addMessage(HELLO, "hallo welt");
  addMessage(OWN, "mein text", ME);
  addMessage(LINK_ONLY, "https://example.com/abc :wave:");
  answerLikeGoogle();
  begin(values);
}

function begin(values: Record<string, unknown>) {
  translate.start();
  for (const key of Object.keys(values).sort()) change(key, values[key]);
  host.timers.advance(500);
}

afterEach(() => {
  translate.stop();
  host.cleanup();
});

const settle = () => Bun.sleep(2);
const change = (key: string, value: unknown) => translate.onSettingChange?.(key, value);

function texts(nodes: UiNode[]): string[] {
  return nodes.flatMap(({ widget_type: type }) => {
    if (typeof type !== "object") return [];
    if ("Text" in type) return [type.Text];
    if ("Button" in type) return [type.Button.label];
    return "Markdown" in type ? [(type as { Markdown: string }).Markdown] : [];
  });
}

const below = (id: string) => texts(host.decorate.show(`message-content-${id}`).flat());

function click(name: string, label?: string) {
  const nodes = host.decorate.show(name).flat();
  const node = nodes.find((node) => node.on_click != null && (!label || texts([node]).includes(label)));
  if (!node) throw new Error(`nothing to click on ${name}: ${texts(nodes)}`);
  host.fireUiEvent(node.on_click!, "Click");
}

const pressBar = (id: string) => click(`msg-bar-${id}`);
const pressChatbar = () => host.fireUiEvent(host.state.chatbarButtons.get("translate-writing").handler_id, "Click");
const lastNotice = () => host.state.notices.at(-1)?.message ?? "";

describe("reading", () => {
  test("one click translates a message, another one hides it", async () => {
    start();
    host.decorate.show(`message-content-${HELLO}`);
    expect(below(HELLO)).toEqual([]);
    pressBar(HELLO);
    expect(below(HELLO)).toEqual(["Translating…"]);
    await settle();
    expect(below(HELLO)).toEqual(["HALLO WELT", "Translated from German by Google", "Hide"]);
    const { url, options } = host.state.fetchCalls[0];
    expect(url).toStartWith("https://translate.googleapis.com/translate_a/single?");
    expect(url).toContain("tl=en");
    expect(url).not.toContain("hallo");
    expect(sentText(options.body)).toBe("hallo welt");

    pressBar(HELLO);
    expect(below(HELLO)).toEqual([]);
    pressBar(HELLO);
    await settle();
    expect(below(HELLO)[0]).toBe("HALLO WELT");
    expect(host.state.fetchCalls.length).toBe(1);
  });

  test("the user's own messages can be translated too", async () => {
    start();
    host.decorate.show(`message-content-${OWN}`);
    pressBar(OWN);
    await settle();
    expect(below(OWN)[0]).toBe("MEIN TEXT");
  });

  test("the description says who gets the text", () => {
    start();
    expect(translate.description).toContain("Google by default");
  });

  test("a refusal is explained and not repeated", async () => {
    start();
    host.state.fetchResponder = () => ({ status: 429, headers: {}, body: "<html>" });
    host.decorate.show(`message-content-${HELLO}`);
    pressBar(HELLO);
    await settle();
    expect(below(HELLO)[0]).toStartWith("Google refuses to translate without a key right now.");
    expect(below(HELLO)[0]).toContain("another service in Translate's settings");
    expect(host.state.fetchCalls.length).toBe(1);

    answerLikeGoogle();
    click(`message-content-${HELLO}`, "Try again");
    await settle();
    expect(below(HELLO)[0]).toBe("HALLO WELT");
  });

  test("a text in the right language is left alone", async () => {
    start();
    answerLikeGoogle("en-GB");
    host.decorate.show(`message-content-${HELLO}`);
    pressBar(HELLO);
    await settle();
    expect(below(HELLO)).toEqual(["This is already in English.", "Hide"]);
  });

  test("messages from before Discord was open are translated too", async () => {
    start({ auto: true });
    const old = "250000000000000001";
    const page = (id: string, content: string) => ({
      id,
      channel_id: "200",
      author: { id: FRIEND, username: "madeup" },
      content,
      timestamp: "2026-12-01T00:00:00Z",
      edited_timestamp: null,
      type: 0,
      attachments: [],
    });
    expect(below(old)).toEqual([]);
    host.loaded.load([page(old, "alter text")]);
    await settle();
    expect(below(old)[0]).toBe("ALTER TEXT");
    host.emitGateway("MESSAGE_UPDATE", { id: old, content: "neuer text" });
    await settle();
    expect(below(old)[0]).toBe("NEUER TEXT");

    translate.stop();
    expect(host.loaded.listening).toBe(0);
    begin({ auto: false });
    host.decorate.show(`message-content-${old}`);
    pressBar(old);
    await settle();
    expect(below(old)[0]).toBe("ALTER TEXT");
  });

  const barPlaces = () => host.decorate.placesOf("msg-bar-").map((place) => JSON.parse(place).before);

  test("the button goes before the three dots, or before Delete while Shift is held", () => {
    start();
    expect(barPlaces()).toEqual([{ names: ["more", "delete"] }]);
    expect(host.decorate.isMenuTranslateShown).toBe(false);
  });

  test("the menu can have it instead, and the bar keeps it for Shift", async () => {
    start({ place: "menu" });
    expect(barPlaces()).toEqual([{ names: ["more", "delete"], without: "more" }]);
    host.decorate.show(`message-content-${HELLO}`);
    host.decorate.pressMenuTranslate(HELLO);
    await settle();
    expect(below(HELLO)[0]).toBe("HALLO WELT");
    host.decorate.pressMenuTranslate(HELLO);
    expect(below(HELLO)).toEqual([]);

    const askedFor = () => new URL(host.state.fetchCalls.at(-1)!.url).searchParams.get("tl");
    for (const [language, asked] of [["es-419", "es"], ["pt-BR", "pt-BR"], ["hr", "hr"]]) {
      host.decorate.pressMenuTranslate(HELLO, language);
      await settle();
      expect(askedFor()).toBe(asked);
      expect(below(HELLO)[0]).toBe("HALLO WELT");
    }

    change("place", "bar");
    expect(host.decorate.isMenuTranslateShown).toBe(false);
    expect(barPlaces()).toEqual([{ names: ["more", "delete"] }]);
  });

  test("a menu chosen earlier is there after a restart", () => {
    start({ place: "menu" });
    translate.stop();
    expect(host.decorate.isMenuTranslateShown).toBe(false);
    begin({});
    expect(host.decorate.isMenuTranslateShown).toBe(true);
    expect(barPlaces().length).toBe(1);
  });

  test("the button stays in the bar if the menu cannot be changed", () => {
    start();
    host.decorate.state.canShowMenuTranslate = false;
    change("place", "menu");
    expect(barPlaces()).toEqual([{ names: ["more", "delete"] }]);
  });

  test("the button stays in the bar if another plugin has the menu", () => {
    start();
    host.decorate.state.isMenuTranslateTaken = true;
    change("place", "menu");
    expect(barPlaces()).toEqual([{ names: ["more", "delete"] }]);
  });

  test("a click always has an answer", async () => {
    start();
    const unknown = "260000000000000001";
    host.decorate.show(`message-content-${unknown}`);
    pressBar(unknown);
    expect(below(unknown)[0]).toBe("Sunrise does not know the text of this message.");
    expect(host.decorate.show(`msg-bar-${LINK_ONLY}`)).toEqual([]);
    expect(host.state.fetchCalls).toEqual([]);
  });

  test("an edited message loses its old translation", async () => {
    start();
    host.decorate.show(`message-content-${HELLO}`);
    pressBar(HELLO);
    await settle();
    host.emitGateway("MESSAGE_UPDATE", { id: HELLO, embeds: [] });
    host.emitGateway("MESSAGE_UPDATE", { id: HELLO, content: "hallo welt" });
    expect(below(HELLO)[0]).toBe("HALLO WELT");
    host.emitGateway("MESSAGE_UPDATE", { id: HELLO, content: "tschüss" });
    expect(below(HELLO)).toEqual([]);
  });

  test("names stand where the message has mentions", async () => {
    start();
    host.state.users.set("55", {
      id: "55",
      username: "madeup",
      discriminator: "0",
      global_name: "Made Up",
      avatar: null,
      bot: false,
      public_flags: 0,
    });
    addMessage(HELLO, "hallo <@55> und <@56>, siehe <#7> <:fox:88>");
    host.decorate.show(`message-content-${HELLO}`);
    pressBar(HELLO);
    await settle();
    expect(below(HELLO)[0]).toBe("HALLO @Made Up UND @someone, SIEHE #channel :fox:");
  });
});

describe("reading automatically", () => {
  test("is off at first, and then leaves the user's own messages alone", async () => {
    start();
    for (const id of [HELLO, OWN, LINK_ONLY]) host.decorate.show(`message-content-${id}`);
    await settle();
    expect(host.state.fetchCalls).toEqual([]);

    change("auto", true);
    await settle();
    expect(below(HELLO)[0]).toBe("HALLO WELT");
    expect(below(OWN)).toEqual([]);
    expect(host.state.fetchCalls.length).toBe(1);
    click(`message-content-${HELLO}`, "Hide");
    await settle();
    expect(below(HELLO)).toEqual([]);
  });

  test("only ever asks the service that the user chose", async () => {
    start({ auto: true, service: "deepl", key: "made-up" });
    host.state.fetchResponder = () => json({ translations: [{ text: "hello", detected_source_language: "DE" }] });
    host.decorate.show(`message-content-${HELLO}`);
    await settle();
    expect(below(HELLO)[0]).toBe("hello");
    expect(host.state.fetchCalls.map(({ url }) => new URL(url).host)).toEqual(["api.deepl.com"]);
    expect(host.state.notices).toEqual([]);
  });

  test("takes a break when something goes wrong", async () => {
    start({ auto: true });
    host.state.fetchResponder = () => {
      throw new Error("translate.googleapis.com cannot be reached");
    };
    for (let i = 0; i < 20; i++) {
      addMessage(`${400000000000000000n + BigInt(i)}`, `text ${"abcdefghijklmnopqrst"[i]}`);
      host.decorate.show(`message-content-${400000000000000000n + BigInt(i)}`);
    }
    await settle();
    expect(host.state.fetchCalls.length).toBe(1);
    expect(host.state.notices.length).toBe(1);
    expect(lastNotice()).toContain("cannot be reached");
  });

  test("a click still translates a message whose automatic translation was cancelled", async () => {
    start({ auto: true });
    addMessage(HELLO, "schau https://example.com an");
    const first = Promise.withResolvers<ReturnType<typeof json>>();
    host.state.fetchResponder = () => first.promise;
    host.decorate.show(`message-content-${HELLO}`);
    expect(host.state.fetchCalls.length).toBe(1);

    change("auto", false);
    pressBar(HELLO);
    expect(host.state.fetchCalls.length).toBe(1);
    answerLikeGoogle();
    first.resolve(json({ sentences: [{ trans: "LOOK AT" }], src: "de" }));
    await settle();
    expect(below(HELLO)).toEqual(["SCHAU https://example.com AN", "Translated from German by Google", "Hide"]);
    expect(host.state.fetchCalls.length).toBe(2);
    expect(host.state.notices).toEqual([]);
  });
});

describe("writing", () => {
  test("is off at first, one press turns it on and another one off", async () => {
    start({ writeLanguage: "de" });
    expect(host.outgoing.listening).toBe(0);
    const button = () => host.state.chatbarButtons.get("translate-writing");
    expect(button().active).toBe(false);
    pressChatbar();
    expect(lastNotice()).toBe("Your messages are translated into German before they are sent");
    expect(button().active).toBe(true);
    expect(button().tooltip).toBe("Translate what you write into German: on");
    answerLikeGoogle("en");
    expect(await host.outgoing.send("good morning <@55>")).toBe("GOOD MORNING <@55>");
    pressChatbar();
    expect(host.outgoing.listening).toBe(0);
    expect(button().active).toBe(false);
  });

  test("a message that cannot be translated is not sent", async () => {
    start({ writeLanguage: "de" });
    pressChatbar();
    host.state.fetchResponder = () => json({}, 500);
    expect(await host.outgoing.send("good morning")).toBeNull();
    host.state.fetchResponder = () => json({ sentences: [], src: "en" });
    expect(await host.outgoing.send("good night")).toBeNull();
  });

  test("a slow translation is announced", async () => {
    start({ writeLanguage: "de" });
    pressChatbar();
    let answer: (value: ReturnType<typeof json>) => void = () => {};
    host.state.fetchResponder = () => new Promise((resolve) => (answer = resolve));
    const sent = host.outgoing.send("good morning");
    await settle();
    expect(lastNotice()).not.toContain("Translating");
    host.timers.advance(1500);
    expect(lastNotice()).toBe("Translating your message…");
    answer(json({ sentences: [{ trans: "guten morgen" }], src: "en" }));
    expect(await sent).toBe("guten morgen");
    expect(host.timers.running).toBe(0);
  });

  test("what needs no translation is sent as it is", async () => {
    start({ writeLanguage: "de" });
    pressChatbar();
    answerLikeGoogle("de");
    expect(await host.outgoing.send("guten morgen")).toBe("guten morgen");
    host.state.fetchCalls.length = 0;
    expect(await host.outgoing.send("https://example.com :wave:")).toBe("https://example.com :wave:");
    expect(host.state.fetchCalls).toEqual([]);
  });

  test("a message right after the start waits for the settings", async () => {
    start({ writeLanguage: "de" });
    pressChatbar();
    translate.stop();
    settings.reset();
    translate.start();
    const sent = host.outgoing.send("good morning");
    change("key", "made-up");
    change("service", "deepl");
    change("writeLanguage", "fr");
    await settle();
    expect(host.state.fetchCalls).toEqual([]);
    host.state.fetchResponder = () => json({ translations: [{ text: "bonjour", detected_source_language: "EN" }] });
    host.timers.advance(500);
    expect(await sent).toBe("bonjour");
    expect(JSON.parse(host.state.fetchCalls[0].options.body).target_lang).toBe("FR");
  });

  test("does not say that it is on if Sunrise cannot change messages", () => {
    start();
    host.raw.messages.onSend = () => {
      throw new Error("Sunrise cannot change messages in this version of Discord yet");
    };
    pressChatbar();
    expect(host.state.chatbarButtons.get("translate-writing").active).toBe(false);
    expect(host.state.notices.map(({ message }) => message)).toEqual([
      "Sunrise cannot change messages in this version of Discord yet.",
    ]);
  });

  test("stays on after a restart until the button is taken away", () => {
    start();
    pressChatbar();
    translate.stop();
    expect(host.outgoing.listening).toBe(0);
    expect(host.state.chatbarButtons.size).toBe(0);
    begin({});
    expect(host.outgoing.listening).toBe(1);
    change("button", false);
    expect(host.outgoing.listening).toBe(0);
    expect(host.state.chatbarButtons.size).toBe(0);
  });
});

describe("what a service must not touch", () => {
  const kept = "@silent hi <@!55> `let x` <a:fox:88> </play:99> <t:1700000000:R> https://example.com/a_b, @everyone #general :+1: :fox:";

  test("comes back unchanged", async () => {
    start({ writeLanguage: "de" });
    pressChatbar();
    answerLikeGoogle("en");
    expect(await host.outgoing.send(kept)).toBe(kept.replace(" hi ", " HI "));
    const sent = sentText(host.state.fetchCalls[0].options.body);
    for (const part of ["55", "let x", "example.com", "everyone", "general", "@silent"]) expect(sent).not.toContain(part);
  });

  test("survives a service that loses the marks", async () => {
    start({ writeLanguage: "de" });
    pressChatbar();
    host.state.fetchResponder = (_url, { body }) =>
      json({ sentences: [{ trans: sentText(body).toUpperCase().replace(/⟦\d+⟧/g, "") }], src: "en" });
    expect(await host.outgoing.send("look at https://example.com/a and <@55> please")).toBe(
      "LOOK AT https://example.com/a AND <@55> PLEASE",
    );
    expect(await host.outgoing.send("a <@1> b <@2> c <@3> d <@4> e <@5> f <@6> g")).toBeNull();
  });
});

describe("services", () => {
  const translateOnce = async (values: Record<string, unknown>, answer: unknown, status = 200) => {
    start(values);
    host.state.fetchResponder = () => json(answer, status);
    host.decorate.show(`message-content-${HELLO}`);
    pressBar(HELLO);
    await settle();
    const shown = below(HELLO);
    const call = host.state.fetchCalls.at(-1);
    return { shown, url: call?.url, headers: call?.options.headers, body: call && call.options.body };
  };

  test("DeepL", async () => {
    const answer = { translations: [{ text: "hello world", detected_source_language: "DE" }] };
    const free = await translateOnce({ service: "deepl", key: " made-up:fx " }, answer);
    expect(free.shown).toEqual(["hello world", "Translated from German by DeepL", "Hide"]);
    expect(free.url).toBe("https://api-free.deepl.com/v2/translate");
    expect(free.headers.Authorization).toBe("DeepL-Auth-Key made-up:fx");
    expect(JSON.parse(free.body)).toEqual({ text: ["hallo welt"], target_lang: "EN-US" });
    translate.stop();
    const pro = await translateOnce({ service: "deepl", key: "made-up" }, {}, 456);
    expect(pro.url).toBe("https://api.deepl.com/v2/translate");
    expect(pro.shown[0]).toStartWith("You have used up what DeepL translates");
    translate.stop();
    const wrong = await translateOnce({ service: "deepl", key: "made-up" }, {}, 403);
    expect(wrong.shown[0]).toBe("DeepL does not accept the API key. Check it in Translate's settings.");
    translate.stop();
    const none = await translateOnce({ service: "deepl" }, answer);
    expect(none.shown[0]).toBe("DeepL needs an API key. Enter it in Translate's settings.");
    expect(none.url).toBeUndefined();
  });

  test("Google Cloud", async () => {
    const answer = { data: { translations: [{ translatedText: "hello world", detectedSourceLanguage: "de" }] } };
    const good = await translateOnce({ service: "google-cloud", key: "made-up" }, answer);
    expect(good.shown[0]).toBe("hello world");
    expect(good.url).toBe("https://translation.googleapis.com/language/translate/v2");
    expect(good.headers["X-goog-api-key"]).toBe("made-up");
    translate.stop();
    const error = { error: { message: "API key not valid. Please pass a valid API key." } };
    const wrong = await translateOnce({ service: "google-cloud", key: "made-up" }, error, 400);
    expect(wrong.shown[0]).toStartWith("Google Cloud does not accept the API key");
  });

  test("LibreTranslate", async () => {
    const answer = { translatedText: "hello world", detectedLanguage: { language: "de" } };
    const server = "http://localhost:5000/translate/";
    const good = await translateOnce({ service: "libretranslate", server, language: "zh-TW" }, answer);
    expect(good.shown).toEqual(["hello world", "Translated from German by LibreTranslate", "Hide"]);
    expect(good.url).toBe("http://localhost:5000/translate");
    expect(JSON.parse(good.body)).toEqual({ q: "hallo welt", source: "auto", target: "zt", format: "text" });
    translate.stop();
    const keyed = await translateOnce({ service: "libretranslate", server, key: "k" }, answer);
    expect(JSON.parse(keyed.body).api_key).toBe("k");
    translate.stop();
    const none = await translateOnce({ service: "libretranslate" }, answer);
    expect(none.shown[0]).toBe("Enter the address of your LibreTranslate server in Translate's settings.");
  });
});

test("languages and words", () => {
  start();
  expect(isLanguage("EN", "en")).toBe(true);
  expect(isLanguage("pt", "pt-BR")).toBe(true);
  expect(isLanguage("nb", "no")).toBe(true);
  expect(isLanguage("zh-CN", "zh-TW")).toBe(false);
  expect(isLanguage(null, "en")).toBe(false);
  expect(["PT", "zh-CN", "iw", "xx"].map(languageName)).toEqual(["Portuguese", "Chinese (simplified)", "Hebrew", "XX"]);
  expect(["", "🙂 123 !?", "<@55> `code`", "ok"].map(hasWords)).toEqual([false, false, false, true]);
});

test("everything disappears with the plugin", async () => {
  start();
  host.decorate.show(`message-content-${HELLO}`);
  pressBar(HELLO);
  translate.stop();
  await settle();
  expect(host.decorate.prefixes).toEqual([]);
  expect(host.state.chatbarButtons.size).toBe(0);
  expect(host.state.gatewayHandlers).toEqual([]);
  expect(host.state.commands.size).toBe(0);
});

describe("batching and bounded concurrency", () => {
  async function waitForAll(cond: () => boolean, timeoutMs = 2000) {
    const deadline = Date.now() + timeoutMs;
    while (!cond()) {
      if (Date.now() > deadline) throw new Error("timed out waiting for translations");
      await Bun.sleep(2);
    }
  }

  test("auto-translating 20 queued messages on Google Cloud sends multi-string q batches in 2 to 3 requests", async () => {
    start({ auto: true, service: "google-cloud", key: "made-up" });
    host.state.fetchResponder = async (_url, { body }) => {
      await Bun.sleep(5);
      const { q } = JSON.parse(body) as { q: string[] };
      return json({
        data: {
          translations: q.map((text) => ({ translatedText: text.toUpperCase(), detectedSourceLanguage: "de" })),
        },
      });
    };
    const ids: string[] = [];
    for (let i = 0; i < 20; i++) {
      const id = `${500000000000000000n + BigInt(i)}`;
      ids.push(id);
      addMessage(id, `nachricht ${i}`);
      host.decorate.show(`message-content-${id}`);
    }
    await waitForAll(() => ids.every((id) => below(id)[0]?.startsWith("NACHRICHT ")));

    expect(host.state.fetchCalls.length).toBeGreaterThanOrEqual(2);
    expect(host.state.fetchCalls.length).toBeLessThanOrEqual(3);
    const batchSizes = host.state.fetchCalls.map(({ options }) => (JSON.parse(options.body).q as string[]).length);
    expect(batchSizes[0]).toBe(1);
    expect(batchSizes.some((size) => size > 1)).toBe(true);
    expect(batchSizes.reduce((a, b) => a + b, 0)).toBe(20);
    for (let i = 0; i < 20; i++) {
      expect(below(ids[i])[0]).toBe(`NACHRICHT ${i}`);
    }
  });

  test("auto-translating 20 queued messages on DeepL sends multi-string text batches in 2 to 3 requests", async () => {
    start({ auto: true, service: "deepl", key: "made-up:fx" });
    host.state.fetchResponder = async (_url, { body }) => {
      await Bun.sleep(5);
      const { text } = JSON.parse(body) as { text: string[] };
      return json({
        translations: text.map((entry) => ({ text: entry.toUpperCase(), detected_source_language: "DE" })),
      });
    };
    const ids: string[] = [];
    for (let i = 0; i < 20; i++) {
      const id = `${510000000000000000n + BigInt(i)}`;
      ids.push(id);
      addMessage(id, `hallo nummer ${i}`);
      host.decorate.show(`message-content-${id}`);
    }
    await waitForAll(() => ids.every((id) => below(id)[0]?.startsWith("HALLO NUMMER ")));

    expect(host.state.fetchCalls.length).toBeGreaterThanOrEqual(2);
    expect(host.state.fetchCalls.length).toBeLessThanOrEqual(3);
    const batchSizes = host.state.fetchCalls.map(({ options }) => (JSON.parse(options.body).text as string[]).length);
    expect(batchSizes[0]).toBe(1);
    expect(batchSizes.some((size) => size > 1)).toBe(true);
    expect(batchSizes.reduce((a, b) => a + b, 0)).toBe(20);
    for (let i = 0; i < 20; i++) {
      expect(below(ids[i])[0]).toBe(`HALLO NUMMER ${i}`);
    }
  });

  test("batch chunking respects character budget for large messages", async () => {
    start({ auto: true, service: "google-cloud", key: "made-up" });
    host.state.fetchResponder = async (_url, { body }) => {
      await Bun.sleep(2);
      const { q } = JSON.parse(body) as { q: string[] };
      return json({
        data: {
          translations: q.map((text) => ({ translatedText: text.toUpperCase(), detectedSourceLanguage: "de" })),
        },
      });
    };
    const ids: string[] = [];
    for (let i = 0; i < 6; i++) {
      const id = `${520000000000000000n + BigInt(i)}`;
      ids.push(id);
      addMessage(id, `${"a".repeat(5000)} ${i}`);
      host.decorate.show(`message-content-${id}`);
    }
    await waitForAll(() => ids.every((id) => below(id)[0]?.startsWith("AAAA")));

    for (const call of host.state.fetchCalls) {
      const q = JSON.parse(call.options.body).q as string[];
      const totalChars = q.reduce((sum, s) => sum + s.length, 0);
      expect(totalChars).toBeLessThanOrEqual(12_000);
    }
    expect(host.state.fetchCalls.length).toBeGreaterThanOrEqual(3);
  });

  test("google auto-translation runs concurrently within cap and stays below MAX_REQUESTS = 8 with manual traffic", async () => {
    start({ auto: true, service: "google" });
    let inFlight = 0;
    let maxAutoOnly = 0;
    let maxOverall = 0;

    host.state.fetchResponder = async (_url, { body }) => {
      inFlight++;
      if (inFlight > maxOverall) maxOverall = inFlight;
      await Bun.sleep(15);
      inFlight--;
      return json({ sentences: [{ trans: sentText(body).toUpperCase() }], src: "de" });
    };

    const autoIds: string[] = [];
    for (let i = 0; i < 12; i++) {
      const id = `${530000000000000000n + BigInt(i)}`;
      autoIds.push(id);
      addMessage(id, `auto nachricht ${i}`);
      host.decorate.show(`message-content-${id}`);
    }
    await waitForAll(() => autoIds.every((id) => below(id)[0]?.startsWith("AUTO NACHRICHT ")));
    maxAutoOnly = maxOverall;

    expect(maxAutoOnly).toBeGreaterThan(1);
    expect(maxAutoOnly).toBeLessThanOrEqual(3);

    // Now flood auto + manual clicks + /translate simultaneously and verify we never reach MAX_REQUESTS = 8.
    maxOverall = 0;
    const moreAutoIds: string[] = [];
    for (let i = 0; i < 12; i++) {
      const id = `${531000000000000000n + BigInt(i)}`;
      moreAutoIds.push(id);
      addMessage(id, `zweite welle ${i}`);
      host.decorate.show(`message-content-${id}`);
    }
    const manualIds: string[] = [];
    for (let i = 0; i < 6; i++) {
      const id = `${532000000000000000n + BigInt(i)}`;
      manualIds.push(id);
      addMessage(id, `manuell ${i}`, ME);
      host.decorate.show(`message-content-${id}`);
      pressBar(id);
    }
    host.runCommand("translate", { text: "befehl eins" });
    host.runCommand("translate", { text: "befehl zwei" });

    await waitForAll(
      () =>
        moreAutoIds.every((id) => below(id)[0]?.startsWith("ZWEITE WELLE ")) &&
        manualIds.every((id) => below(id)[0]?.startsWith("MANUELL ")),
    );
    expect(maxOverall).toBeGreaterThan(3);
    expect(maxOverall).toBeLessThan(8);
  });

  test("libretranslate auto-translation overlaps up to cap <= 4 and stays below MAX_REQUESTS = 8", async () => {
    start({ auto: true, service: "libretranslate", server: "http://localhost:5000" });
    let inFlight = 0;
    let maxInFlight = 0;

    host.state.fetchResponder = async (_url, { body }) => {
      inFlight++;
      if (inFlight > maxInFlight) maxInFlight = inFlight;
      await Bun.sleep(15);
      inFlight--;
      const { q } = JSON.parse(body) as { q: string };
      return json({ translatedText: q.toUpperCase(), detectedLanguage: { language: "de" } });
    };

    const ids: string[] = [];
    for (let i = 0; i < 12; i++) {
      const id = `${540000000000000000n + BigInt(i)}`;
      ids.push(id);
      addMessage(id, `libre nachricht ${i}`);
      host.decorate.show(`message-content-${id}`);
    }
    await waitForAll(() => ids.every((id) => below(id)[0]?.startsWith("LIBRE NACHRICHT ")));

    expect(maxInFlight).toBeGreaterThan(1);
    expect(maxInFlight).toBeLessThanOrEqual(4);
  });

  test("placeholder recovery batches 6 segments in 1 request on Google Cloud and DeepL and runs concurrently on Google", async () => {
    const input = "eins <@1> zwei <@2> drei <@3> vier <@4> funf <@5> sechs";
    const expected = "EINS <@1> ZWEI <@2> DREI <@3> VIER <@4> FUNF <@5> SECHS";

    // Google Cloud: 1 initial request + 1 batched recovery request of 6 segments = 2 fetches total.
    start({ service: "google-cloud", key: "made-up", writeLanguage: "en" });
    pressChatbar();
    host.state.fetchResponder = (_url, { body }) => {
      const { q } = JSON.parse(body) as { q: string[] };
      return json({
        data: {
          translations: q.map((t) => ({
            translatedText: t.toUpperCase().replace(/⟦\d+⟧/g, ""),
            detectedSourceLanguage: "de",
          })),
        },
      });
    };
    expect(await host.outgoing.send(input)).toBe(expected);
    expect(host.state.fetchCalls.length).toBe(2);
    expect(JSON.parse(host.state.fetchCalls[1].options.body).q).toEqual(["eins", "zwei", "drei", "vier", "funf", "sechs"]);
    translate.stop();
    host.cleanup();

    // DeepL: 1 initial request + 1 batched recovery request of 6 segments = 2 fetches total.
    start({ service: "deepl", key: "made-up:fx", writeLanguage: "en" });
    pressChatbar();
    host.state.fetchResponder = (_url, { body }) => {
      const { text } = JSON.parse(body) as { text: string[] };
      return json({
        translations: text.map((t) => ({
          text: t.toUpperCase().replace(/⟦\d+⟧/g, ""),
          detected_source_language: "DE",
        })),
      });
    };
    expect(await host.outgoing.send(input)).toBe(expected);
    expect(host.state.fetchCalls.length).toBe(2);
    expect(JSON.parse(host.state.fetchCalls[1].options.body).text).toEqual(["eins", "zwei", "drei", "vier", "funf", "sechs"]);
    translate.stop();
    host.cleanup();

    // Google: concurrent recovery bounded to <= 3 in-flight, producing identical reassembled output.
    start({ service: "google", writeLanguage: "en" });
    pressChatbar();
    let inFlight = 0;
    let maxInFlight = 0;
    host.state.fetchResponder = async (_url, { body }) => {
      inFlight++;
      if (inFlight > maxInFlight) maxInFlight = inFlight;
      await Bun.sleep(10);
      inFlight--;
      return json({
        sentences: [{ trans: sentText(body).toUpperCase().replace(/⟦\d+⟧/g, "") }],
        src: "de",
      });
    };
    expect(await host.outgoing.send(input)).toBe(expected);
    expect(host.state.fetchCalls.length).toBe(7);
    expect(maxInFlight).toBeGreaterThan(1);
    expect(maxInFlight).toBeLessThanOrEqual(3);
  });

  test("batch response with missing entries triggers error backoff without corrupting sibling messages", async () => {
    start({ auto: true, service: "google-cloud", key: "made-up" });
    let calls = 0;
    host.state.fetchResponder = async (_url, { body }) => {
      calls++;
      await Bun.sleep(5);
      const { q } = JSON.parse(body) as { q: string[] };
      if (calls === 1) {
        return json({
          data: {
            translations: q.map((t) => ({ translatedText: t.toUpperCase(), detectedSourceLanguage: "de" })),
          },
        });
      }
      // Return fewer translations than requested in the batch.
      return json({
        data: {
          translations: q.slice(0, 1).map((t) => ({ translatedText: t.toUpperCase(), detectedSourceLanguage: "de" })),
        },
      });
    };

    const ids: string[] = [];
    for (let i = 0; i < 6; i++) {
      const id = `${550000000000000000n + BigInt(i)}`;
      ids.push(id);
      addMessage(id, `meldung ${i}`);
      host.decorate.show(`message-content-${id}`);
    }
    await waitForAll(() => host.state.notices.length === 1);

    // First message (cold-start probe) succeeded; remaining batch items must NOT be populated with corrupted text.
    expect(below(ids[0])[0]).toBe("MELDUNG 0");
    for (let i = 1; i < 6; i++) {
      expect(below(ids[i])).toEqual([]);
    }
    expect(host.state.notices.length).toBe(1);
    expect(lastNotice()).toContain("Automatic translation stops for a minute");
  });

  test("one corrupted placeholder message inside a batch recovers cleanly without corrupting sibling messages", async () => {
    start({ auto: true, service: "deepl", key: "made-up" });
    host.state.fetchResponder = async (_url, { body }) => {
      await Bun.sleep(5);
      const { text } = JSON.parse(body) as { text: string[] };
      return json({
        translations: text.map((t) => ({
          // Corrupt placeholder markers only on the message containing ⟦0⟧.
          text: t.includes("⟦0⟧") ? t.toUpperCase().replace(/⟦\d+⟧/g, "") : t.toUpperCase(),
          detected_source_language: "DE",
        })),
      });
    };

    const ids = [0, 1, 2, 3, 4].map((i) => `${560000000000000000n + BigInt(i)}`);
    addMessage(ids[0], "erste nachricht");
    addMessage(ids[1], "zweite nachricht");
    addMessage(ids[2], "schau https://example.com/x und <@55> bitte");
    addMessage(ids[3], "vierte nachricht");
    addMessage(ids[4], "funfte nachricht");
    for (const id of ids) host.decorate.show(`message-content-${id}`);

    await waitForAll(() => ids.every((id) => below(id).length > 0));

    expect(below(ids[0])[0]).toBe("ERSTE NACHRICHT");
    expect(below(ids[1])[0]).toBe("ZWEITE NACHRICHT");
    expect(below(ids[2])[0]).toBe("SCHAU https://example.com/x UND @someone BITTE");
    expect(below(ids[3])[0]).toBe("VIERTE NACHRICHT");
    expect(below(ids[4])[0]).toBe("FUNFTE NACHRICHT");
    expect(host.state.notices).toEqual([]);
    // 1 cold-start probe + 1 batch for remaining 4 + 1 batched recovery for ids[2] = 3 requests.
    expect(host.state.fetchCalls.length).toBe(3);
  });

  test("unrecoverable placeholder corruption (> MAX_PIECES) in a batch does not corrupt sibling messages", async () => {
    start({ auto: true, service: "google-cloud", key: "made-up" });
    host.state.fetchResponder = async (_url, { body }) => {
      await Bun.sleep(5);
      const { q } = JSON.parse(body) as { q: string[] };
      return json({
        data: {
          translations: q.map((t) => ({
            translatedText: t.includes("⟦0⟧") ? t.toUpperCase().replace(/⟦\d+⟧/g, "") : t.toUpperCase(),
            detectedSourceLanguage: "de",
          })),
        },
      });
    };

    const ids = [0, 1, 2, 3].map((i) => `${570000000000000000n + BigInt(i)}`);
    addMessage(ids[0], "probe nachricht");
    addMessage(ids[1], "gute nachricht eins");
    addMessage(ids[2], "a <@1> b <@2> c <@3> d <@4> e <@5> f <@6> g");
    addMessage(ids[3], "gute nachricht zwei");
    for (const id of ids) host.decorate.show(`message-content-${id}`);

    await waitForAll(() => host.state.notices.length === 1);

    expect(below(ids[0])[0]).toBe("PROBE NACHRICHT");
    expect(below(ids[1])[0]).toBe("GUTE NACHRICHT EINS");
    expect(below(ids[2])).toEqual([]);
    expect(below(ids[3])[0]).toBe("GUTE NACHRICHT ZWEI");
    expect(host.state.notices.length).toBe(1);
    expect(lastNotice()).toContain("mixed up the links and mentions");
  });

  test("a language chosen while messages are translated is used for all of them", async () => {
    for (const status of [200, 500]) {
      start({ auto: true });
      const answers: (() => void)[] = [];
      host.state.fetchResponder = (url, { body }) => {
        const to = /tl=(\w+)/.exec(url)![1];
        const answer = json({ sentences: [{ trans: `${to} ${sentText(body)}` }], src: "de" }, to === "en" ? status : 200);
        return new Promise((resolve) => answers.push(() => resolve(answer)));
      };
      below(HELLO);
      expect(answers.length).toBe(1);

      change("language", "fr");
      answers.shift()!();
      await settle();
      expect(answers.length).toBe(1);
      answers.shift()!();
      await settle();
      expect(below(HELLO)[0]).toBe("fr hallo welt");
      expect(host.state.notices).toEqual([]);
      translate.stop();
      host.cleanup();
    }
  });

  test("duplicate texts in a batch share one cached translation result", async () => {
    start({ auto: true, service: "google-cloud", key: "made-up" });
    host.state.fetchResponder = async (_url, { body }) => {
      await Bun.sleep(5);
      const { q } = JSON.parse(body) as { q: string[] };
      return json({
        data: {
          translations: q.map((t) => ({ translatedText: t.toUpperCase(), detectedSourceLanguage: "de" })),
        },
      });
    };

    const ids = [0, 1, 2, 3, 4].map((i) => `${580000000000000000n + BigInt(i)}`);
    addMessage(ids[0], "erstes wort");
    addMessage(ids[1], "gleicher text");
    addMessage(ids[2], "gleicher text");
    addMessage(ids[3], "gleicher text");
    addMessage(ids[4], "anderer text");
    for (const id of ids) host.decorate.show(`message-content-${id}`);

    await waitForAll(() => ids.every((id) => below(id).length > 0));

    expect(below(ids[1])[0]).toBe("GLEICHER TEXT");
    expect(below(ids[2])[0]).toBe("GLEICHER TEXT");
    expect(below(ids[3])[0]).toBe("GLEICHER TEXT");
    const allSent = host.state.fetchCalls.flatMap(({ options }) => JSON.parse(options.body).q as string[]);
    expect(allSent.filter((s) => s === "gleicher text").length).toBe(1);
  });
});
