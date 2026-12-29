import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { createSunriseClient, type LoadedMessage } from "@sunrise/sdk";
import messageLogger from "../builtin/message-logger.ts";
import { menuTarget } from "./mock-api/context-menu.ts";
import { createMockHost } from "./mock-host.ts";

const message = (id: string, content: string, more: Partial<LoadedMessage> = {}): LoadedMessage => ({
  id,
  channel_id: "200",
  guild_id: "300",
  author: { id: "99", username: "friend" },
  content,
  timestamp: "2026-12-20T01:00:00Z",
  edited_timestamp: null,
  type: 0,
  attachments: [],
  ...more,
});

describe("loaded messages", () => {
  test("plugins read what Discord has loaded and hear about more", () => {
    const host = createMockHost("history");
    const ctx = createSunriseClient();
    host.loaded.load([message("1", "one"), message("2", "two", { channel_id: "201" })]);
    expect(ctx.messages.loaded().map((m) => m.id)).toEqual(["1", "2"]);
    expect(ctx.messages.loaded("201").map((m) => m.content)).toEqual(["two"]);

    const heard: string[] = [];
    const stop = ctx.messages.onLoaded((page) => heard.push(...page.map((m) => m.id)));
    host.loaded.load([message("3", "three")]);
    stop();
    host.loaded.load([message("4", "four")]);
    expect(heard).toEqual(["3"]);
    expect(host.loaded.listening).toBe(0);
    host.cleanup();
  });
});

const ME = "100000000000000001";
const CHANNEL = "400000000000000001";
const SERVER = "300000000000000001";

describe("MessageLogger", () => {
  let host: ReturnType<typeof createMockHost>;

  beforeEach(() => {
    host = createMockHost("message-logger");
    messageLogger.settings!.reset();
    messageLogger.start();
  });
  afterEach(() => {
    messageLogger.stop();
    host.cleanup();
  });

  const inServer = { channel_id: CHANNEL, guild_id: SERVER };
  const load = (id: string, content = "hello", more: Partial<LoadedMessage> = {}) =>
    host.loaded.load([message(id, content, { ...inServer, ...more })]);
  const remove = (id: string) => host.emitGateway("MESSAGE_DELETE", { id, ...inServer });
  const change = (id: string, content: string) =>
    host.emitGateway("MESSAGE_UPDATE", { id, ...inServer, content, edited_timestamp: "2026-12-20T01:01:00Z" });
  const texts = (id: string) =>
    host.decorate.show(`message-content-${id}`).flat().flatMap(({ widget_type }) =>
      typeof widget_type === "object" && "Text" in widget_type ? [widget_type.Text] : []);
  const isRed = (id: string) => host.decorate.styles(`msg-${id}`).some(({ bg }) => bg != null);
  const on = (messageId: string) => menuTarget("message", { messageId });
  const menu = (id: string) => host.contextMenu.open(on(id)).map(({ label }) => label);

  test("a deleted message stays, and Discord still deletes it", () => {
    load("1", "hello", { attachments: [{ id: "9", filename: "cat.png", url: "", size: 1 }] });
    expect(texts("1")).toEqual([]);
    expect(remove("1")).toBe("Pass");
    expect([...host.loaded.kept]).toEqual(["1"]);
    expect(texts("1")).toEqual(["Deleted · cat.png"]);
    expect(isRed("1")).toBe(true);
    expect(host.decorate.styles("message-content-1")).toEqual([]);
    expect(host.state.replays).toEqual([]);
    expect(host.state.storage.size).toBe(0);
  });

  test("many can be deleted at once, also some that Discord never loaded", () => {
    for (const id of ["1", "2", "3"]) load(id);
    expect(host.emitGateway("MESSAGE_DELETE_BULK", { ids: ["1", "3", "4"], ...inServer })).toBe("Pass");
    expect([...host.loaded.kept]).toEqual(["1", "3"]);
    expect(isRed("2")).toBe(false);
  });

  test("an edited message shows what it said before, the newest version first", () => {
    host.state.users.set("99", { id: "99", username: "friend", global_name: "Friend" } as any);
    load("1", "one <@99> <:wave:123> ||secret||");
    expect(change("1", "two")).toBe("Pass");
    load("1", "two");
    change("1", "two");
    change("1", "three");
    expect(texts("1")).toEqual(["two", "one @Friend :wave: (spoiler)"]);
    expect(isRed("1")).toBe(false);
  });

  test("edits from while Discord was not connected are found", () => {
    const edits = [{ edited_at: "2026-12-20T01:01:00Z", previous_content: "one", new_content: "two" }];
    host.state.messageEdits.set("1", edits);
    load("1", "two", { edited_timestamp: "2026-12-20T01:01:00Z" });
    expect(texts("1")).toEqual(["one"]);
  });

  test("leaves out the messages it should", () => {
    host.state.relationships.push({ id: 5, user_id: 5, relationship_type: 2, nickname: null });
    messageLogger.settings!.set("ignoreBots", true);
    load("1", "mine", { author: { id: ME, username: "me" } });
    load("2", "bot", { author: { id: "7", username: "bot", bot: true } });
    load("3", "blocked", { author: { id: "5", username: "blocked" } });
    load("4", "only you can see this", { flags: 64 });
    for (const id of ["1", "2", "3", "4"]) {
      change(id, "changed");
      remove(id);
      expect(texts(id)).toEqual([]);
    }
    expect(host.loaded.kept.size).toBe(0);

    messageLogger.settings!.set("ignoreSelf", false);
    remove("1");
    expect([...host.loaded.kept]).toEqual(["1"]);
  });

  test("keeps nothing as long as it does not know who the user is", () => {
    host.state.currentUserId = null;
    load("1");
    remove("1");
    expect(host.loaded.kept.size).toBe(0);
  });

  test("/ml-ignore ignores a channel with its threads, or a server, and stops again", () => {
    const thread = "400000000000000002";
    host.state.channels.set(CHANNEL, { id: CHANNEL, name: "general", parent_id: null } as any);
    host.state.channels.set(thread, { id: thread, name: "thread", parent_id: CHANNEL } as any);
    host.state.guilds.set(SERVER, { id: SERVER, name: "Cats, dogs" } as any);
    const ignore = (what?: string) => host.runCommand("ml-ignore", what ? { what } : {}, CHANNEL, SERVER);
    const isKept = (id: string, channel_id: string) => {
      load(id, "hello", { channel_id });
      host.emitGateway("MESSAGE_DELETE", { id, channel_id, guild_id: SERVER });
      return host.loaded.kept.has(id);
    };

    expect(ignore().reply_text).toBe("MessageLogger ignores #general from now on.");
    expect(messageLogger.settings!.store.ignored).toBe(`#general ${CHANNEL}`);
    expect([isKept("1", CHANNEL), isKept("2", thread), isKept("3", "400000000000000003")]).toEqual([false, false, true]);
    ignore("server");
    expect(messageLogger.settings!.store.ignored).toBe(`#general ${CHANNEL}, Cats  dogs ${SERVER}`);
    expect(isKept("4", "400000000000000003")).toBe(false);
    ignore("server");
    expect(ignore().reply_text).toBe("MessageLogger no longer ignores #general.");
    expect(messageLogger.settings!.store.ignored).toBe("");
    expect(isKept("5", CHANNEL)).toBe(true);
    expect(host.runCommand("ml-ignore", { what: "server" }, CHANNEL, null).ok).toBe(false);
  });

  test("Clear History in the menu of a deleted message removes it", () => {
    load("1");
    load("2");
    expect(menu("1")).toEqual([]);
    remove("1");
    expect(menu("1")).toEqual(["Clear History"]);
    expect(host.contextMenu.open(on("1"))[0].icon).toBe("icons/ChatX.svg");
    expect(menu("2")).toEqual([]);
    host.contextMenu.press(on("1"), "Clear History");
    expect([menu("1"), texts("1"), isRed("1"), host.loaded.kept.size]).toEqual([[], [], false, 0]);
  });

  test("Clear History in the menu of an edited message removes what it said before", () => {
    load("1", "one");
    change("1", "two");
    load("1", "two");
    change("1", "three");
    expect([menu("1"), texts("1")]).toEqual([["Clear History"], ["two", "one"]]);
    host.contextMenu.press(on("1"), "Clear History");
    expect([menu("1"), texts("1")]).toEqual([[], []]);
    load("1", "three");
    change("1", "four");
    expect([menu("1"), texts("1")]).toEqual([["Clear History"], ["three"]]);
  });

  test("Clear History is only on messages that it still has something of", () => {
    for (let id = 1; id <= 1001; id++) load(String(id));
    host.emitGateway("MESSAGE_DELETE_BULK", { ids: Array.from({ length: 1001 }, (_, at) => String(at + 1)), ...inServer });
    expect([menu("1"), menu("2"), menu("1001")]).toEqual([[], ["Clear History"], ["Clear History"]]);
  });

  test("works in versions of Sunrise that cannot add to the menu", () => {
    messageLogger.stop();
    host.contextMenu.state.canAdd = false;
    messageLogger.start();
    load("1");
    remove("1");
    expect([isRed("1"), menu("1")]).toEqual([true, []]);
  });

  test("/ml-clear and turning it off remove everything", () => {
    for (const id of ["1", "2"]) load(id);
    remove("1");
    change("2", "changed");
    expect([isRed("1"), texts("2")]).toEqual([true, ["hello"]]);
    expect([menu("1"), menu("2")]).toEqual([["Clear History"], ["Clear History"]]);
    expect(host.runCommand("ml-clear").reply_text).toBe("Cleared 2 messages.");
    expect([isRed("1"), texts("2"), host.loaded.kept.size]).toEqual([false, [], 0]);
    expect([menu("1"), menu("2")]).toEqual([[], []]);

    load("3");
    remove("3");
    messageLogger.stop();
    expect(host.loaded.kept.size).toBe(0);
    expect(host.decorate.prefixes).toEqual([]);
    expect(host.contextMenu.state.items).toEqual([]);
    expect(host.loaded.listening).toBe(0);
  });

  test("only the newest are kept", () => {
    for (let id = 1; id <= 1001; id++) load(String(id));
    host.emitGateway("MESSAGE_DELETE_BULK", { ids: Array.from({ length: 1001 }, (_, at) => String(at + 1)), ...inServer });
    expect([isRed("1"), isRed("2"), isRed("1001")]).toEqual([false, true, true]);
  });

  test("removes the messages that older versions saved to the disk", () => {
    for (const id of ["1", "2", "3"]) host.state.storage.set(`ml:msg:${id}`, "{}");
    host.state.storage.set("other", "1");
    host.timers.advance(1000);
    expect([...host.state.storage.keys()]).toEqual(["other"]);
    expect(host.timers.running).toBe(0);
  });

  test("does not collide 64-bit snowflakes for blocked users or ignored parent channels", () => {
    const blockedId = "1234567890123456768";
    const distinctId = "1234567890123456769";
    host.state.relationships.push({ id: blockedId, user_id: blockedId, relationship_type: 2, nickname: null });

    load("1", "from blocked", { author: { id: blockedId, username: "blocked" } });
    load("2", "from distinct", { author: { id: distinctId, username: "distinct" } });
    remove("1");
    remove("2");
    expect([...host.loaded.kept]).toEqual(["2"]);

    const ignoredParent = "1234567890123456768";
    const distinctParent = "1234567890123456769";
    const ignoredThread = "500000000000000001";
    const distinctThread = "500000000000000002";
    host.state.channels.set(ignoredThread, { id: ignoredThread, name: "ignored-thread", parent_id: ignoredParent } as any);
    host.state.channels.set(distinctThread, { id: distinctThread, name: "distinct-thread", parent_id: distinctParent } as any);
    messageLogger.settings!.set("ignored", ignoredParent);

    load("3", "in ignored parent", { channel_id: ignoredThread });
    load("4", "in distinct parent", { channel_id: distinctThread });
    host.emitGateway("MESSAGE_DELETE", { id: "3", channel_id: ignoredThread, guild_id: SERVER });
    host.emitGateway("MESSAGE_DELETE", { id: "4", channel_id: distinctThread, guild_id: SERVER });
    expect(host.loaded.kept.has("3")).toBe(false);
    expect(host.loaded.kept.has("4")).toBe(true);
  });

  test("skips getRelationships for uncached deletes and unedited loaded batches, and caches across repeated events", () => {
    let relationshipReads = 0;
    const origGetRelationships = host.raw.store.getRelationships;
    host.raw.store.getRelationships = () => {
      relationshipReads++;
      return origGetRelationships();
    };

    // Uncached deletes and unedited loads should never fetch relationships
    remove("missing-1");
    host.emitGateway("MESSAGE_DELETE_BULK", { ids: ["missing-2", "missing-3"], ...inServer });
    load("1", "hello");
    load("2", "world");
    expect(relationshipReads).toBe(0);

    // Repeated edits and cached deletes should fetch relationships only once
    change("1", "hello edited 1");
    change("1", "hello edited 2");
    remove("1");
    remove("2");
    expect(relationshipReads).toBe(1);
    expect([...host.loaded.kept]).toEqual(["1", "2"]);
  });

  test("invalidates cached blocked users on RELATIONSHIP_ADD, RELATIONSHIP_REMOVE, and READY", () => {
    let relationshipReads = 0;
    const origGetRelationships = host.raw.store.getRelationships;
    host.raw.store.getRelationships = () => {
      relationshipReads++;
      return origGetRelationships();
    };

    const userA = "700000000000000001";
    const userB = "700000000000000002";

    // Pre-READY: currentUserId is null, should not fetch or cache relationships
    host.state.currentUserId = null;
    load("0", "pre-ready", { author: { id: userA, username: "a" } });
    remove("0");
    expect(relationshipReads).toBe(0);
    expect(host.loaded.kept.has("0")).toBe(false);

    // READY sets currentUserId and invalidates cache
    host.state.currentUserId = ME;
    host.emitGateway("READY", {});
    load("1", "from A", { author: { id: userA, username: "a" } });
    remove("1");
    expect(relationshipReads).toBe(1);
    expect(host.loaded.kept.has("1")).toBe(true);

    // RELATIONSHIP_ADD blocks userA -> next event refreshes cache and ignores userA
    host.state.relationships.push({ id: userA, user_id: userA, relationship_type: 2, nickname: null });
    host.emitGateway("RELATIONSHIP_ADD", { id: userA, type: 2 });
    load("2", "from blocked A", { author: { id: userA, username: "a" } });
    remove("2");
    expect(relationshipReads).toBe(2);
    expect(host.loaded.kept.has("2")).toBe(false);

    // RELATIONSHIP_REMOVE unblocks userA -> next event refreshes cache and keeps userA
    host.state.relationships.length = 0;
    host.emitGateway("RELATIONSHIP_REMOVE", { id: userA, type: 2 });
    load("3", "from unblocked A", { author: { id: userA, username: "a" } });
    remove("3");
    expect(relationshipReads).toBe(3);
    expect(host.loaded.kept.has("3")).toBe(true);

    // READY refreshes cache when relationships change on reconnect
    host.state.relationships.push({ id: userB, user_id: userB, relationship_type: 2, nickname: null });
    host.emitGateway("READY", {});
    load("4", "from blocked B", { author: { id: userB, username: "b" } });
    remove("4");
    expect(relationshipReads).toBe(4);
    expect(host.loaded.kept.has("4")).toBe(false);
  });

  test("applies ignored setting and /ml-ignore changes immediately and removes all gateway listeners on stop", () => {
    host.state.channels.set(CHANNEL, { id: CHANNEL, name: "general", parent_id: null } as any);
    host.state.guilds.set(SERVER, { id: SERVER, name: "Guild" } as any);

    // Initially kept
    load("1", "one");
    remove("1");
    expect(host.loaded.kept.has("1")).toBe(true);

    // settings.set("ignored", ...) takes effect immediately
    messageLogger.settings!.set("ignored", CHANNEL);
    load("2", "two");
    remove("2");
    expect(host.loaded.kept.has("2")).toBe(false);

    // Clearing via settings.set("ignored", "") takes effect immediately
    messageLogger.settings!.set("ignored", "");
    load("3", "three");
    remove("3");
    expect(host.loaded.kept.has("3")).toBe(true);

    // /ml-ignore toggles immediately
    expect(host.runCommand("ml-ignore", {}, CHANNEL, SERVER).ok).toBe(true);
    load("4", "four");
    remove("4");
    expect(host.loaded.kept.has("4")).toBe(false);

    // Gateway listeners include READY, RELATIONSHIP_ADD, RELATIONSHIP_REMOVE and are all removed on stop()
    const registeredEvents = new Set(host.state.gatewayHandlers.map((h) => h.event));
    expect(registeredEvents.has("READY")).toBe(true);
    expect(registeredEvents.has("RELATIONSHIP_ADD")).toBe(true);
    expect(registeredEvents.has("RELATIONSHIP_REMOVE")).toBe(true);

    messageLogger.stop();
    expect(host.state.gatewayHandlers).toEqual([]);
  });
});
