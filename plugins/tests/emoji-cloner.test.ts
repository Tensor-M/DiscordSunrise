import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import type { ClickedExpression, ModalSpec, UiNode } from "@sunrise/sdk";
import cloner, { cleanName, initials, whyNot } from "../builtin/emoji-cloner.ts";
import { createMockHost } from "./mock-host.ts";

const EMOJI: ClickedExpression = { kind: "emoji", id: "1300000000000000300", animated: true, format: "png" };
const STICKER: ClickedExpression = { kind: "sticker", id: "1300000000000000301", animated: false, format: "png" };
const CATS = { id: "1300000000000000001", name: "Cats", icon: null };
const DOGS = { id: "1300000000000000002", name: "Dog's Den", icon: null };

describe("emoji-cloner", () => {
  let host: ReturnType<typeof createMockHost>;

  const modal = () => host.state.modals.get("clone-expression") as ModalSpec | undefined;
  const nodes = (): UiNode[] => [...(modal()?.body_nodes ?? []), ...(modal()?.footer_nodes ?? [])];
  const node = (key: string) => nodes().find((it) => it.key === key)!;
  const texts = () =>
    nodes().flatMap(({ widget_type: type }) => (typeof type === "object" && "Text" in type ? [type.Text] : []));
  const click = (key: string) => host.fireUiEvent(node(key).on_click!, "Click");
  const type = (key: string, text: string) => host.fireUiEvent(node(key).on_change!, { Input: text });
  const addButton = () => (node("add").widget_type as { Button: { label: string; disabled: boolean } }).Button;

  beforeEach(() => {
    host = createMockHost("emoji-cloner", cloner.permissions);
    host.expressions.state.servers = [CATS, DOGS];
    cloner.start();
  });

  afterEach(() => {
    cloner.stop();
    host.cleanup();
  });

  test("the item asks for a server and adds the emoji to it", () => {
    expect(host.expressions.state.menuItem).toMatchObject({ emojiLabel: "Clone Emoji", stickerLabel: "Clone Sticker" });
    expect(modal()).toBeUndefined();
    host.expressions.click(EMOJI);
    expect(modal()!.title).toBe("Clone Emoji");
    expect(texts()).toContain("Cats");
    expect(texts()).toContain("DD");
    expect(host.expressions.state.loads).toMatchObject([{ expression: EMOJI }]);

    host.expressions.finishLoad({ picture: "sunrise/pictures/1.gif", name: "party_cat" });
    expect(node("name").widget_type).toMatchObject({ Input: { value: "party_cat" } });
    expect(addButton().disabled).toBe(true);
    click(`server-${CATS.id}`);
    expect(addButton().disabled).toBe(false);
    type("name", "my cat!");
    click("add");
    expect(host.expressions.state.adds).toMatchObject([{ serverId: CATS.id, expression: EMOJI, name: "my_cat_" }]);
    expect(addButton()).toMatchObject({ label: "Adding…", disabled: true });

    host.expressions.finishAdd({ ok: true });
    expect(modal()).toBeUndefined();
    expect(host.state.notices).toMatchObject([{ level: "Success", message: "Added :my_cat_: to Cats" }]);
  });

  test("a name that the click brings is there at once", () => {
    host.expressions.click({ ...EMOJI, name: "party_cat" });
    expect(node("name").widget_type).toMatchObject({ Input: { value: "party_cat" } });
    host.expressions.finishLoad({ picture: "sunrise/pictures/1.gif", name: null });
    expect(node("name").widget_type).toMatchObject({ Input: { value: "party_cat" } });
  });

  test("the dialog stays open and says why it did not work", () => {
    host.expressions.click(STICKER);
    host.expressions.finishLoad({ picture: "sunrise/pictures/1.png", name: "Party Cat!" });
    click(`server-${DOGS.id}`);
    click("add");
    host.expressions.finishAdd({ ok: false, code: 30039, message: "Maximum number of stickers reached (5)" });
    expect(texts()).toContain("This server has no free sticker slots.");
    expect(addButton()).toMatchObject({ label: "Add to Server", disabled: false });
    click(`server-${CATS.id}`);
    expect(texts()).not.toContain("This server has no free sticker slots.");
    expect(host.expressions.state.adds[0].name).toBe("Party Cat!");
  });

  test("what cannot be added is said right away", () => {
    host.expressions.click({ ...STICKER, format: "lottie", animated: true });
    expect(texts()).toContain("Discord's own animated stickers cannot be added to servers.");
    expect(host.expressions.state.loads).toEqual([]);
    expect(addButton().disabled).toBe(true);

    host.expressions.state.servers = [];
    host.expressions.click(EMOJI);
    expect(texts()).toContain("You cannot add emojis to any of your servers.");

    host.expressions.finishLoad({ picture: null, name: null });
    expect(texts()).toContain("This emoji could not be loaded.");
  });

  test("a long list can be searched, and icons come in later", () => {
    const servers = Array.from({ length: 9 }, (_, at) => ({ ...CATS, id: `${CATS.id}${at}`, name: `Server ${at}` }));
    host.expressions.state.servers = servers;
    host.expressions.click(EMOJI);
    type("search", "SERVER 7");
    expect(texts().filter((text) => text.startsWith("Server "))).toEqual(["Server 7"]);
    click(`server-${servers[7].id}`);
    type("search", "server 7");
    type("name", "wave");
    host.expressions.finishLoad({ picture: "sunrise/pictures/1.gif", name: null });
    expect(addButton().disabled).toBe(false);
    type("search", "nothing");
    expect(addButton().disabled).toBe(true);
    expect(texts()).toContain("No server has this name.");
    type("search", "");
    host.expressions.state.servers = servers.map((server) => ({ ...server, icon: "sunrise/pictures/2.png" }));
    host.expressions.finishIcons();
    expect(nodes().filter((it) => JSON.stringify(it.widget_type).includes("pictures/2.png"))).toHaveLength(9);
  });

  test("an answer for a closed dialog does not open it again", () => {
    host.expressions.click(EMOJI);
    host.fireUiEvent(modal()!.on_close!, "Click");
    host.state.modals.clear();
    host.expressions.finishLoad({ picture: "sunrise/pictures/1.gif", name: "late" });
    host.expressions.finishIcons();
    expect(modal()).toBeUndefined();
    host.expressions.click(EMOJI);
    cloner.stop();
    expect(modal()).toBeUndefined();
    expect(host.expressions.state.menuItem).toBeNull();
    cloner.start();
  });

  test("names fit what Discord allows", () => {
    expect(cleanName("emoji", " a-b c ")).toBe("a_b_c");
    expect(cleanName("emoji", "x".repeat(40))).toHaveLength(32);
    expect(cleanName("sticker", " Party Cat! ")).toBe("Party Cat!");
    expect(initials("Dog's Den for Everyone")).toBe("DDf");
    expect(whyNot({ ok: false, message: "Invalid Asset" })).toBe("Discord says: Invalid Asset");
    expect(whyNot({ ok: false })).toBe("Discord could not add it. Try again.");
  });

  test("streaming 100 server icons calls servers() once and skips hidden icon deltas", () => {
    const servers = Array.from({ length: 100 }, (_, i) => ({
      id: `130000000000000${String(i).padStart(4, "0")}`,
      name: `Server ${String(i).padStart(3, "0")}`,
      icon: null as string | null,
    }));
    host.expressions.state.servers = servers;

    let openModalCalls = 0;
    const origOpenModal = host.raw.gui.openModal;
    host.raw.gui.openModal = (modalJson) => {
      openModalCalls += 1;
      origOpenModal(modalJson);
    };

    host.expressions.click(EMOJI);
    expect(host.expressions.state.serversCalls).toBe(1);
    expect(openModalCalls).toBe(1);

    // Stream 100 icons in batches of 8 (12 batches of 8 + 1 final batch of 4 = 13 callbacks).
    for (let start = 0; start < servers.length; start += 8) {
      const batch = servers.slice(start, start + 8);
      const delta = Object.fromEntries(
        batch.map((server, idx) => [server.id, `sunrise/pictures/icon-${start + idx}.png`]),
      );
      host.expressions.finishIcons(start + 8 >= servers.length, delta);
    }

    // servers() was only called once during open(), never on icon batch callbacks.
    expect(host.expressions.state.serversCalls).toBe(1);
    expect(openModalCalls).toBe(1 + 13);
    expect(nodes().filter((it) => JSON.stringify(it.widget_type).includes("sunrise/pictures/icon-"))).toHaveLength(100);

    // Reopen and filter to Server 099, then deliver icons for Servers 000..007 (filtered out).
    host.expressions.click(EMOJI);
    expect(host.expressions.state.serversCalls).toBe(2);
    type("search", "Server 099");
    const callsAfterSearch = openModalCalls;

    host.expressions.finishIcons(false, {
      [servers[0].id]: "sunrise/pictures/hidden-0.png",
      [servers[1].id]: "sunrise/pictures/hidden-1.png",
    });
    expect(openModalCalls).toBe(callsAfterSearch);

    // Delivering an icon for the visible server triggers exactly one rebuild.
    host.expressions.finishIcons(true, {
      [servers[99].id]: "sunrise/pictures/visible-99.png",
    });
    expect(openModalCalls).toBe(callsAfterSearch + 1);
    expect(nodes().some((it) => JSON.stringify(it.widget_type).includes("visible-99.png"))).toBe(true);

    // Clearing search reveals the icons merged while filtered out.
    type("search", "");
    expect(nodes().some((it) => JSON.stringify(it.widget_type).includes("hidden-0.png"))).toBe(true);
  });

  test("typing a 10-character name skips redundant modal rebuilds and still submits latest name", () => {
    const servers = Array.from({ length: 100 }, (_, i) => ({
      id: `130000000000000${String(i).padStart(4, "0")}`,
      name: `Server ${String(i).padStart(3, "0")}`,
      icon: null as string | null,
    }));
    host.expressions.state.servers = servers;

    let openModalCalls = 0;
    const origOpenModal = host.raw.gui.openModal;
    host.raw.gui.openModal = (modalJson) => {
      openModalCalls += 1;
      origOpenModal(modalJson);
    };

    host.expressions.click(EMOJI);
    host.expressions.finishLoad({ picture: "sunrise/pictures/1.gif", name: null });
    click(`server-${servers[0].id}`);
    // Clear initial fallback name so canAdd becomes false.
    type("name", "");
    expect(addButton().disabled).toBe(true);

    const callsBeforeTyping = openModalCalls;
    const typed = "party_cats"; // 10 characters
    for (let len = 1; len <= typed.length; len += 1) {
      type("name", typed.slice(0, len));
    }

    // Only 1 modal rebuild when canAdd transitions from false -> true at length 2.
    expect(openModalCalls - callsBeforeTyping).toBe(1);
    expect(addButton().disabled).toBe(false);

    // Clicking add uses the full 10-character name stored in plugin state.
    click("add");
    expect(host.expressions.state.adds).toMatchObject([
      { serverId: servers[0].id, expression: EMOJI, name: "party_cats" },
    ]);

    // If an error is displayed, typing in Name clears it with one rebuild, then skips subsequent ones.
    host.expressions.finishAdd({ ok: false, code: 30008, message: "Full" });
    expect(texts()).toContain("This server has no free emoji slots.");
    const callsAfterError = openModalCalls;
    type("name", "party_cats1");
    type("name", "party_cats12");
    expect(openModalCalls - callsAfterError).toBe(1);
    expect(texts()).not.toContain("This server has no free emoji slots.");
  });

  test("typing a 10-character search query filters accurately and preserves valid selection", () => {
    const servers = Array.from({ length: 100 }, (_, i) => ({
      id: `130000000000000${String(i).padStart(4, "0")}`,
      name: i === 42 ? "Sunrise Guild" : `Server ${String(i).padStart(3, "0")}`,
      icon: null as string | null,
    }));
    host.expressions.state.servers = servers;

    let openModalCalls = 0;
    const origOpenModal = host.raw.gui.openModal;
    host.raw.gui.openModal = (modalJson) => {
      openModalCalls += 1;
      origOpenModal(modalJson);
    };

    host.expressions.click(EMOJI);
    host.expressions.finishLoad({ picture: "sunrise/pictures/1.gif", name: "wave" });
    click(`server-${servers[42].id}`);
    expect(addButton().disabled).toBe(false);

    const callsBeforeSearch = openModalCalls;
    const query = "sunrise gu"; // 10 characters
    for (let len = 1; len <= query.length; len += 1) {
      type("search", query.slice(0, len));
    }
    expect(openModalCalls - callsBeforeSearch).toBe(query.length);
    expect(texts()).toContain("Sunrise Guild");
    expect(addButton().disabled).toBe(false);
  });
});
