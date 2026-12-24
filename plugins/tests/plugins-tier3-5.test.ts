import { describe, expect, test } from "bun:test";
import { DISCORD_EPOCH } from "@sunrise/sdk";
import messageLatency from "../builtin/message-latency.ts";
import pronounDb, { formatPronounSets } from "../builtin/pronoun-db.ts";
import quickCss from "../builtin/quick-css.ts";
import quickReply, { settings as quickReplySettings } from "../builtin/quick-reply.ts";
import sendTimestamps, { expandInlineTimestamps, parseTimestampInput } from "../builtin/send-timestamps.ts";
import textReplace, { applyTextReplacements } from "../builtin/text-replace.ts";
import customRpc from "../builtin/custom-rpc.ts";
import { createMockHost } from "./mock-host.ts";

describe("Tier 3, 4, and 5 built-in plugins", () => {
  test("MessageLatency uses Path A2 message.time template without mutating message.content", () => {
    const host = createMockHost("message-latency");
    messageLatency.start();
    const tpl = host.state.templates.find((t) => t.slot_id === "message.time");
    expect(tpl).toBeDefined();
    expect(tpl?.when_expr).not.toBeNull();
    expect(tpl?.badge_text).not.toBeNull();

    const base = 1_766_000_000_000n;
    const nonce = String((base - DISCORD_EPOCH) << 22n);
    const id = String((base + 3_400n - DISCORD_EPOCH) << 22n);
    const outcome = host.emitGateway("MESSAGE_CREATE", {
      id,
      nonce,
      author: { id: "123", bot: false },
      content: "unchanged body",
    });
    expect(outcome).toBe("Pass");
    expect(host.state.meta.get("message-latency")?.get(id)?.get("latencyMs")).toBe("3400");
    messageLatency.stop();
    host.cleanup();
  });

  test("PronounDB fetches, caches, and registers username.badges template", async () => {
    const host = createMockHost("pronoun-db");
    expect(formatPronounSets({ en: ["they", "them"] })).toBe("they/them");
    expect(formatPronounSets({ en: ["she", "they"] })).toBe("she/they");
    host.state.fetchResponder = () => ({
      status: 200,
      headers: {},
      body: JSON.stringify({ "77": { sets: { en: ["she"] } } }),
    });
    pronounDb.start();
    expect(host.state.templates.some((t) => t.slot_id === "username.badges")).toBe(true);
    host.emitGateway("MESSAGE_CREATE", { id: "900", author: { id: "77", bot: false } });
    host.emitGateway("MESSAGE_CREATE", { id: "901", author: { id: "77", bot: false } });
    expect(host.state.fetchCalls.length).toBe(0);
    host.timers.advance(50);
    await Bun.sleep(1);
    const pronounsOf = (id: string) => host.state.meta.get("pronoun-db")?.get(id)?.get("pronouns");
    expect(pronounsOf("900")).toBe('"she/her"');
    expect(pronounsOf("901")).toBe('"she/her"');
    expect(host.state.fetchCalls.length).toBe(1);
    expect(new URL(host.state.fetchCalls[0]!.url).searchParams.get("ids")).toBe("77");

    host.state.fetchResponder = () => {
      throw new Error("no network");
    };
    host.emitGateway("MESSAGE_CREATE", { id: "902", author: { id: "78", bot: false } });
    host.timers.advance(50);
    await Bun.sleep(1);
    expect(pronounsOf("902")).toBeUndefined();
    expect(host.state.storage.has("pdb:u:78")).toBe(false);
    pronounDb.stop();
    host.cleanup();
  });

  test("PronounDB batches 10 distinct uncached users into 1 request", async () => {
    const host = createMockHost("pronoun-db");
    host.state.fetchResponder = (url) => {
      const ids = (new URL(url).searchParams.get("ids") ?? "").split(",").filter(Boolean);
      const body = Object.fromEntries(ids.map((id) => [id, { sets: { en: ["they"] } }]));
      return { status: 200, headers: {}, body: JSON.stringify(body) };
    };
    pronounDb.start();

    for (let i = 1; i <= 10; i++) {
      host.emitGateway("MESSAGE_CREATE", { id: `m${i}`, author: { id: `u${i}`, bot: false } });
    }
    expect(host.state.fetchCalls.length).toBe(0);

    host.timers.advance(50);
    await Bun.sleep(1);

    expect(host.state.fetchCalls.length).toBe(1);
    const requestedIds = (new URL(host.state.fetchCalls[0]!.url).searchParams.get("ids") ?? "").split(",");
    expect(requestedIds).toEqual(["u1", "u2", "u3", "u4", "u5", "u6", "u7", "u8", "u9", "u10"]);
    for (let i = 1; i <= 10; i++) {
      expect(host.state.meta.get("pronoun-db")?.get(`m${i}`)?.get("pronouns")).toBe('"they/them"');
      expect(host.state.guiRules.has(`pdb-m${i}`)).toBe(true);
    }

    pronounDb.stop();
    host.cleanup();
  });

  test("PronounDB splits bursts larger than 50 distinct users into chunks of at most 50 IDs", async () => {
    const host = createMockHost("pronoun-db");
    host.state.fetchResponder = (url) => {
      const ids = (new URL(url).searchParams.get("ids") ?? "").split(",").filter(Boolean);
      const body = Object.fromEntries(ids.map((id) => [id, { sets: { en: ["he"] } }]));
      return { status: 200, headers: {}, body: JSON.stringify(body) };
    };
    pronounDb.start();

    for (let i = 1; i <= 65; i++) {
      host.emitGateway("MESSAGE_CREATE", { id: `burst-${i}`, author: { id: `user-${i}`, bot: false } });
    }
    // First 50 flush immediately when the batch fills to 50 unique IDs.
    expect(host.state.fetchCalls.length).toBe(1);
    const firstChunk = (new URL(host.state.fetchCalls[0]!.url).searchParams.get("ids") ?? "").split(",");
    expect(firstChunk.length).toBe(50);

    // Remaining 15 flush when the coalescing timer fires.
    host.timers.advance(50);
    await Bun.sleep(1);
    expect(host.state.fetchCalls.length).toBe(2);
    const secondChunk = (new URL(host.state.fetchCalls[1]!.url).searchParams.get("ids") ?? "").split(",");
    expect(secondChunk.length).toBe(15);

    for (let i = 1; i <= 65; i++) {
      expect(host.state.meta.get("pronoun-db")?.get(`burst-${i}`)?.get("pronouns")).toBe('"he/him"');
    }

    pronounDb.stop();
    host.cleanup();
  });

  test("PronounDB negatively caches empty 2xx responses with a non-null sentinel and shorter TTL", async () => {
    const host = createMockHost("pronoun-db");
    const recordedTtls = new Map<string, number | undefined>();
    const origSet = host.raw.storage.set;
    host.raw.storage.set = (key, valueJson, ttlSecs) => {
      recordedTtls.set(key, ttlSecs);
      origSet(key, valueJson, ttlSecs);
    };

    host.state.fetchResponder = () => ({
      status: 200,
      headers: {},
      body: JSON.stringify({
        "pos-user": { sets: { en: ["she"] } },
        "empty-user": { sets: {} },
      }),
    });
    pronounDb.start();

    host.emitGateway("MESSAGE_CREATE", { id: "p1", author: { id: "pos-user", bot: false } });
    host.emitGateway("MESSAGE_CREATE", { id: "e1", author: { id: "empty-user", bot: false } });
    host.emitGateway("MESSAGE_CREATE", { id: "e2", author: { id: "empty-user", bot: false } });
    host.timers.advance(50);
    await Bun.sleep(1);
    expect(host.state.fetchCalls.length).toBe(1);

    // Three more consecutive messages from empty-user trigger zero additional HTTP fetches.
    for (const msgId of ["e3", "e4", "e5"]) {
      host.emitGateway("MESSAGE_CREATE", { id: msgId, author: { id: "empty-user", bot: false } });
      host.timers.advance(50);
      await Bun.sleep(1);
    }
    expect(host.state.fetchCalls.length).toBe(1);
    expect(host.state.meta.get("pronoun-db")?.get("e1")?.get("pronouns")).toBeUndefined();

    // Non-null JSON sentinel stored in ctx.storage with a shorter TTL than positive results.
    const rawNegative = host.state.storage.get("pdb:u:empty-user");
    expect(rawNegative).toBeDefined();
    expect(JSON.parse(rawNegative!)).not.toBeNull();
    const posTtl = recordedTtls.get("pdb:u:pos-user")!;
    const negTtl = recordedTtls.get("pdb:u:empty-user")!;
    expect(negTtl).toBeGreaterThan(0);
    expect(negTtl).toBeLessThan(posTtl);

    // Restarting the plugin still respects the persisted negative cache entry in ctx.storage.
    pronounDb.stop();
    pronounDb.start();
    host.emitGateway("MESSAGE_CREATE", { id: "e6", author: { id: "empty-user", bot: false } });
    host.timers.advance(50);
    await Bun.sleep(1);
    expect(host.state.fetchCalls.length).toBe(1);

    pronounDb.stop();
    host.cleanup();
  });

  test("PronounDB skips negative caching on HTTP errors and thrown fetches so later messages retry", async () => {
    const host = createMockHost("pronoun-db");
    pronounDb.start();

    host.state.fetchResponder = () => ({ status: 503, headers: {}, body: "unavailable" });
    host.emitGateway("MESSAGE_CREATE", { id: "err-http-1", author: { id: "flaky-http", bot: false } });
    host.timers.advance(50);
    await Bun.sleep(1);
    expect(host.state.fetchCalls.length).toBe(1);
    expect(host.state.storage.has("pdb:u:flaky-http")).toBe(false);

    host.state.fetchResponder = () => ({
      status: 200,
      headers: {},
      body: JSON.stringify({ "flaky-http": { sets: { en: ["they"] } } }),
    });
    host.emitGateway("MESSAGE_CREATE", { id: "err-http-2", author: { id: "flaky-http", bot: false } });
    host.timers.advance(50);
    await Bun.sleep(1);
    expect(host.state.fetchCalls.length).toBe(2);
    expect(host.state.meta.get("pronoun-db")?.get("err-http-2")?.get("pronouns")).toBe('"they/them"');

    host.state.fetchResponder = () => {
      throw new Error("timeout");
    };
    host.emitGateway("MESSAGE_CREATE", { id: "err-throw-1", author: { id: "flaky-throw", bot: false } });
    host.timers.advance(50);
    await Bun.sleep(1);
    expect(host.state.fetchCalls.length).toBe(3);
    expect(host.state.storage.has("pdb:u:flaky-throw")).toBe(false);

    host.state.fetchResponder = () => ({
      status: 200,
      headers: {},
      body: JSON.stringify({ "flaky-throw": { sets: { en: ["he"] } } }),
    });
    host.emitGateway("MESSAGE_CREATE", { id: "err-throw-2", author: { id: "flaky-throw", bot: false } });
    host.timers.advance(50);
    await Bun.sleep(1);
    expect(host.state.fetchCalls.length).toBe(4);
    expect(host.state.meta.get("pronoun-db")?.get("err-throw-2")?.get("pronouns")).toBe('"he/him"');

    pronounDb.stop();
    host.cleanup();
  });

  test("PronounDB cancels pending batch timer on stop and emits no stray fetch or GUI rules", async () => {
    const host = createMockHost("pronoun-db");
    host.state.fetchResponder = () => ({
      status: 200,
      headers: {},
      body: JSON.stringify({ "stop-user": { sets: { en: ["she"] } } }),
    });
    pronounDb.start();

    host.emitGateway("MESSAGE_CREATE", { id: "stop-msg", author: { id: "stop-user", bot: false } });
    expect(host.timers.running).toBe(1);
    expect(host.state.fetchCalls.length).toBe(0);

    pronounDb.stop();
    expect(host.timers.running).toBe(0);

    host.timers.advance(100);
    await Bun.sleep(1);
    expect(host.state.fetchCalls.length).toBe(0);
    expect(host.state.guiRules.size).toBe(0);

    host.cleanup();
  });

  test("PronounDB deduplicates repeated messages for a user while a batch is in flight", async () => {
    const host = createMockHost("pronoun-db");
    let resolveFetch!: (resp: { status: number; headers: Record<string, string>; body: string }) => void;
    host.state.fetchResponder = () =>
      new Promise((resolve) => {
        resolveFetch = resolve;
      });
    pronounDb.start();

    host.emitGateway("MESSAGE_CREATE", { id: "inf-1", author: { id: "inflight-u", bot: false } });
    host.timers.advance(50);
    expect(host.state.fetchCalls.length).toBe(1);

    // Second message arrives while the first batch request is still in flight.
    host.emitGateway("MESSAGE_CREATE", { id: "inf-2", author: { id: "inflight-u", bot: false } });
    host.timers.advance(50);
    expect(host.state.fetchCalls.length).toBe(1);

    resolveFetch({
      status: 200,
      headers: {},
      body: JSON.stringify({ "inflight-u": { sets: { en: ["she"] } } }),
    });
    await Bun.sleep(1);

    expect(host.state.fetchCalls.length).toBe(1);
    expect(host.state.meta.get("pronoun-db")?.get("inf-1")?.get("pronouns")).toBe('"she/her"');
    expect(host.state.meta.get("pronoun-db")?.get("inf-2")?.get("pronouns")).toBe('"she/her"');
    expect(host.state.guiRules.has("pdb-inf-1")).toBe(true);
    expect(host.state.guiRules.has("pdb-inf-2")).toBe(true);

    pronounDb.stop();
    host.cleanup();
  });

  test("QuickCSS manages user-layer stylesheet and Studio keybind", () => {
    const host = createMockHost("quick-css");
    quickCss.start();
    expect(host.state.styles.get("quick-css.user")?.layer).toBe(2);
    expect(host.state.keybinds.length).toBe(1);
    const res = host.runCommand("quickcss", { action: "set", css: "view(chat) { opacity: 0.95; }" });
    expect(res.ok).toBe(true);
    expect(host.state.styles.get("quick-css.user")?.source).toContain("opacity: 0.95");
    host.runCommand("quickcss", { action: "toggle" });
    expect(host.state.styles.get("quick-css.user")?.enabled).toBe(false);
    expect(host.runCommand("quickcss", { action: "studio" }).ok).toBe(true);
    expect(host.state.modals.has("quick-css-studio")).toBe(true);
    host.state.modals.clear();
    const [studio] = host.state.keybinds;
    expect(studio!.shortcut).toBe("ctrl-shift-q");
    host.fireUiEvent(studio!.handler_id);
    expect(host.state.modals.has("quick-css-studio")).toBe(true);
    expect(host.state.notices.length).toBe(1);
    quickCss.stop();
    expect(host.state.styles.has("quick-css.user")).toBe(false);
    expect(host.state.modals.size).toBe(0);
    expect(host.state.keybinds.length).toBe(0);
    host.cleanup();
  });

  test("QuickReply moves the reply up and down with Ctrl+Up and Ctrl+Down", () => {
    const host = createMockHost("quick-reply", quickReply.permissions);
    quickReply.start();
    const press = (shortcut: string) =>
      host.fireUiEvent(host.state.keybinds.find((keybind) => keybind.shortcut === shortcut)!.handler_id);
    press("ctrl-up");
    quickReplySettings.set("ping", false);
    press("ctrl-down");
    expect(host.state.replyMoves).toEqual([
      { to: "older", ping: true },
      { to: "newer", ping: false },
    ]);
    quickReply.stop();
    expect(host.state.keybinds.length).toBe(0);
    host.cleanup();
  });

  test("SendTimestamps parses relative durations and expands inline tokens", () => {
    const host = createMockHost("send-timestamps");
    const fixedNow = 1_700_000_000_000;
    expect(parseTimestampInput("in 10m", fixedNow)).toBe(1_700_000_600);
    expect(expandInlineTimestamps("meet {{ts:unix:1700000000:F}}", "R", fixedNow)).toBe("meet <t:1700000000:F>");

    sendTimestamps.start();
    const out = host.emitRestRequest({
      method: "POST",
      path: "/channels/200/messages",
      headers: {},
      body: JSON.stringify({ content: "ready {{ts:unix:1700001234:R}}" }),
    });
    expect(JSON.parse((out as any).body!).content).toBe("ready <t:1700001234:R>");
    expect(host.runCommand("timestamp", { time: "unix:1700001234", style: "f" }).send_content).toBe("<t:1700001234:f>");
    sendTimestamps.stop();
    host.cleanup();
  });

  test("TextReplace transforms outbound messages while preserving fenced code blocks", () => {
    const host = createMockHost("text-replace");
    const sample = applyTextReplacements(
      "ok :shrug: ```js\nconst s = ':shrug:';\n``` done",
      [{ find: ":shrug:", replace: "¯\\_(ツ)_/¯", regex: false, caseSensitive: false, enabled: true }],
      true,
    );
    expect(sample).toBe("ok ¯\\_(ツ)_/¯ ```js\nconst s = ':shrug:';\n``` done");
    textReplace.start();
    const out = host.emitRestRequest({
      method: "POST",
      path: "/channels/200/messages",
      headers: {},
      body: JSON.stringify({ content: "hi :shrug:" }),
    });
    expect(JSON.parse((out as any).body!).content).toBe("hi ¯\\_(ツ)_/¯");
    textReplace.stop();
    host.cleanup();
  });

  test("CustomRPC publishes and clears local IPC presence activity", () => {
    const host = createMockHost("custom-rpc");
    customRpc.start();
    expect(host.state.rpcActivity?.name).toBe("DiscordSunrise");
    host.runCommand("rpc", { action: "set", details: "Testing", state: "Online" });
    expect(host.state.rpcActivity?.details).toBe("Testing");
    customRpc.stop();
    expect(host.state.rpcActivity).toBeNull();
    expect(host.state.rpcClearCount).toBeGreaterThanOrEqual(1);
    host.cleanup();
  });
});
