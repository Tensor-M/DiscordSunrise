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

  test("icons of servers that the search hides do not draw the dialog again", () => {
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
    const shows = (picture: string) => nodes().some((it) => JSON.stringify(it.widget_type).includes(picture));

    host.expressions.click(EMOJI);
    type("search", "Server 099");
    const callsAfterSearch = openModalCalls;

    servers[0].icon = "sunrise/pictures/hidden-0.png";
    servers[1].icon = "sunrise/pictures/hidden-1.png";
    host.expressions.finishIcons(false);
    expect(openModalCalls).toBe(callsAfterSearch);

    servers[99].icon = "sunrise/pictures/visible-99.png";
    host.expressions.finishIcons(false);
    expect(openModalCalls).toBe(callsAfterSearch + 1);
    expect(shows("visible-99.png")).toBe(true);

    host.expressions.finishIcons();
    expect(openModalCalls).toBe(callsAfterSearch + 1);

    type("search", "");
    expect(shows("hidden-0.png")).toBe(true);
    expect(shows("hidden-1.png")).toBe(true);
  });

  test("the name field keeps every typed letter", () => {
    host.expressions.click(EMOJI);
    host.expressions.finishLoad({ picture: "sunrise/pictures/1.gif", name: "wave" });
    click(`server-${CATS.id}`);
    const typed = "party_cats";
    for (let length = 0; length <= typed.length; length += 1) {
      const name = typed.slice(0, length);
      type("name", name);
      expect(node("name").widget_type).toMatchObject({ Input: { value: name } });
    }
    click("add");
    expect(host.expressions.state.adds).toMatchObject([{ serverId: CATS.id, expression: EMOJI, name: typed }]);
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
