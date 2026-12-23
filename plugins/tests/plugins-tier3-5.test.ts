import { describe, expect, test } from "bun:test";
import { DISCORD_EPOCH } from "@sunrise/sdk";
import messageLatency from "../builtin/message-latency.ts";
import pronounDb, { formatPronounSets } from "../builtin/pronoun-db.ts";
import readAllNotifications from "../builtin/read-all-notifications.ts";
import spotifyControls from "../builtin/spotify-controls.ts";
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
    await Bun.sleep(1);
    const pronounsOf = (id: string) => host.state.meta.get("pronoun-db")?.get(id)?.get("pronouns");
    expect(pronounsOf("900")).toBe('"she/her"');
    expect(pronounsOf("901")).toBe('"she/her"');
    expect(host.state.fetchCalls.length).toBe(1);

    host.state.fetchResponder = () => {
      throw new Error("no network");
    };
    host.emitGateway("MESSAGE_CREATE", { id: "902", author: { id: "78", bot: false } });
    await Bun.sleep(1);
    expect(pronounsOf("902")).toBeUndefined();
    pronounDb.stop();
    host.cleanup();
  });

  test("ReadAllNotificationsButton mounts server_list.item and fires token-blind ack POSTs", () => {
    const host = createMockHost("read-all-notifications");
    host.state.readStates.set("200", { channel_id: "200", last_message_id: "999", mention_count: 3 });
    readAllNotifications.start();
    host.emitGateway("READY", { read_state: [{ id: "200" }] });
    const btn = host.state.mountedSlots.get("server_list.item")?.nodes[0];
    expect(btn?.on_click).not.toBeNull();
    host.fireUiEvent(btn!.on_click!, "Click");
    expect(host.state.sentRest.length).toBe(1);
    expect(host.state.sentRest[0].path).toBe("/channels/200/messages/999/ack");
    expect(host.state.sentRest[0].headers.Authorization).toBeUndefined();
    readAllNotifications.stop();
    host.cleanup();
  });

  test("SpotifyControls mounts interactive panel in user_area.panel", () => {
    const host = createMockHost("spotify-controls");
    spotifyControls.start();
    host.emitGateway("PRESENCE_UPDATE", {
      user: { id: "100000000000000001" },
      activities: [{ name: "Spotify", activity_type: 2, details: "Daybreak", state: "Artist X", start_ms: 0, end_ms: 185000 }],
    });
    const panel = host.state.mountedSlots.get("user_area.panel");
    expect(panel).toBeDefined();
    expect(panel?.nodes.some((n) => typeof n.widget_type === "object" && "Text" in n.widget_type && n.widget_type.Text === "Daybreak")).toBe(true);
    expect(panel?.nodes.filter((n) => typeof n.widget_type === "object" && "Button" in n.widget_type).length).toBe(3);
    spotifyControls.stop();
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
