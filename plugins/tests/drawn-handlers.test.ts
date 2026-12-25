import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { allocateHandlerId, createSunriseClient, ui, type SunriseClient, type UiEvent, type UiNode, type VNode } from "@sunrise/sdk";
import { createMockHost } from "./mock-host.ts";

let host: ReturnType<typeof createMockHost>;
let ctx: SunriseClient;

beforeEach(() => {
  host = createMockHost("drawer");
  ctx = createSunriseClient("drawer", "drawer");
});
afterEach(() => host.cleanup());

const handlers = () => host.state.uiHandlers.size;
const idsIn = (nodes: UiNode[]) =>
  nodes.flatMap(({ on_click, on_change }) => [on_click, on_change]).filter((id) => id != null) as number[];
const click = (id: number) => {
  const handler = host.state.uiHandlers.get(id);
  handler?.('"Click"');
  return handler !== undefined;
};
const drawOthers = (times = 2300) => {
  const first = allocateHandlerId();
  for (let round = 0; round < times; round++) ctx.gui.append("place", button(() => {}), "others");
  return () => [...host.state.uiHandlers.keys()].filter((id) => id < first);
};
const button = (onClick: () => void, label = "Go"): VNode => ui.row({ onClick }, ui.text(label));

describe("handlers of drawings", () => {
  test("do not pile up when a rule is drawn again and again", () => {
    let clicked = -1;
    for (let round = 0; round < 20_000; round++) {
      ctx.gui.append("place", button(() => (clicked = round)), "mine");
    }
    expect(handlers()).toBeLessThan(2010);
    const [id] = idsIn(host.state.guiRules.get("mine")!.payload);
    expect(click(id)).toBe(true);
    expect(clicked).toBe(19_999);
  });

  test("an old drawing that is still on screen can be clicked for long", () => {
    const clicked: string[] = [];
    ctx.gui.append("place", button(() => clicked.push("old")), "mine");
    const [old] = idsIn(host.state.guiRules.get("mine")!.payload);
    for (let round = 0; round < 1900; round++) ctx.gui.append("place", button(() => clicked.push("new")), "mine");
    expect(click(old)).toBe(true);
    drawOthers(1900);
    expect(click(old)).toBe(true);
    drawOthers();
    expect(click(old)).toBe(false);
    const [current] = idsIn(host.state.guiRules.get("mine")!.payload);
    expect(click(current)).toBe(true);
    expect(clicked).toEqual(["old", "old", "new"]);
  });

  test("typing into a field that is redrawn with every letter never stops working", () => {
    let query = "";
    const draw = () => {
      const onChange = (event: UiEvent) => {
        if (typeof event === "object" && "Input" in event) query = event.Input;
        for (let result = 0; result < 30; result++) ctx.gui.append("place", button(() => {}), `result ${result}`);
        draw();
      };
      ctx.gui.append("place", ui.textInput({ value: query, onChange }), "field");
    };
    draw();
    const [focused] = idsIn(host.state.guiRules.get("field")!.payload);
    for (let letters = 1; letters <= 500; letters++) {
      host.state.uiHandlers.get(focused)!(JSON.stringify({ Input: "a".repeat(letters) }));
    }
    expect(query.length).toBe(500);
  });

  test("a call that is cut off half way leaves its buttons working", () => {
    const draw = ctx.gui.decorate("row-", () => button(() => {}));
    host.decorate.show("row-100000000000000001");
    const { setDecorations } = host.raw.gui!;
    host.raw.gui!.setDecorations = (...args) => {
      setDecorations(...args);
      throw new Error("interrupted");
    };
    expect(() => draw.refresh()).toThrow("interrupted");
    host.raw.gui!.setDecorations = setDecorations;
    drawOthers();
    expect(idsIn(host.decorate.shownNodes).map(click)).toEqual([true]);
  });

  test("a handler that the plugin registered itself is never taken away", () => {
    let clicked = 0;
    const id = allocateHandlerId();
    ctx.slots.onEvent(id, () => clicked++);
    const draw = () => ctx.gui.prepend("place", ui.row({ onClick: id }, ui.text("Play")), "player");
    for (let round = 0; round < 20; round++) {
      const remove = draw();
      if (round % 3 === 0) remove();
      drawOthers(500);
    }
    draw();
    expect(click(id)).toBe(true);
    expect(clicked).toBe(1);
  });

  test("one tree in two places works until both are gone, and again later", () => {
    let clicked = 0;
    const tree = button(() => clicked++);
    const removeFirst = ctx.gui.append("a", tree, "first");
    const removeSecond = ctx.gui.append("b", tree, "second");
    const [id] = idsIn(host.state.guiRules.get("first")!.payload);
    removeFirst();
    drawOthers();
    expect(click(id)).toBe(true);
    removeSecond();
    drawOthers();
    expect(click(id)).toBe(false);
    ctx.gui.append("a", tree, "first");
    drawOthers();
    expect(click(id)).toBe(true);
    expect(clicked).toBe(2);
  });

  test("nothing is taken away when the host refuses the new drawing", () => {
    ctx.gui.append("place", button(() => {}), "mine");
    const [id] = idsIn(host.state.guiRules.get("mine")!.payload);
    const { append } = host.raw.gui!;
    host.raw.gui!.append = () => {
      throw new Error("no");
    };
    expect(() => ctx.gui.append("place", button(() => {}), "mine")).toThrow("no");
    host.raw.gui!.append = append;
    drawOthers();
    expect(click(id)).toBe(true);
  });

  test("slots, templates and unmounting", () => {
    for (let round = 0; round < 500; round++) {
      ctx.slots.mount("channel_list.decorator", "7", button(() => {}));
      ctx.slots.mount("channel_list.decorator", String(round), button(() => {}));
      ctx.slots.mountTemplate("message.accessory", { onClick: () => {} });
      if (round > 0) ctx.slots.unmount("channel_list.decorator", String(round - 1));
    }
    ctx.slots.mount("channel_list.decorator more", "7", button(() => {}));
    ctx.slots.unmount("channel_list.decorator");
    ctx.slots.unmount("message.accessory");
    const left = drawOthers();
    expect(left()).toEqual(idsIn([...host.state.mountedTargets.values()].flatMap(({ nodes }) => nodes)));
    expect(left().length).toBe(1);
  });

  test("buttons, menus, dialogs and settings sections", () => {
    const onClick = () => {};
    for (let round = 0; round < 300; round++) {
      ctx.gui.mountChatbarButton({ id: "chat", tooltip: "Chat", icon: 1, onClick });
      ctx.gui.updateChatbarButton({ id: "chat", onClick: () => {} });
      ctx.gui.updateChatbarButton({ id: "chat", active: round % 2 === 0 });
      ctx.gui.mountTitleBarButton({ id: "title", tooltip: "Title", icon: 1, onClick });
      ctx.gui.updateTitleBarButton({ id: "title", onClickOutside: () => {} });
      ctx.gui.addContextMenuItem({ id: "item", label: "Item", onClick });
      ctx.gui.registerSettingsSection({ id: "section", title: "Section", tree: button(onClick) });
      ctx.gui.openModal({ id: "dialog", title: "Dialog", body: button(onClick), footer: button(onClick), onClose() {} });
    }
    const chat = host.state.chatbarButtons.get("chat")!;
    const title = host.titleBar.buttons.get("title")!;
    const dialog = host.state.modals.get("dialog")!;
    let left = drawOthers();
    const used = [
      chat.handler_id,
      title.handler_id,
      title.outside_handler_id!,
      host.state.contextMenuItems.at(-1)!.handler_id,
      ...idsIn(host.state.settingsSections.at(-1)!.nodes),
      ...idsIn([...dialog.body_nodes, ...dialog.footer_nodes!]),
      dialog.on_close!,
    ];
    expect(used.map(click)).toEqual(used.map(() => true));
    expect(left().length).toBe(used.length);

    ctx.gui.updateTitleBarButton({ id: "title", onClickOutside: null });
    ctx.gui.closeModal();
    ctx.gui.unmountChatbarButton("chat");
    ctx.gui.unmountTitleBarButton("title");
    ctx.gui.clearAll();
    left = drawOthers();
    expect(left()).toEqual([]);
  });

  test("a button that two clients of the plugin share", () => {
    const other = createSunriseClient("drawer", "drawer");
    const options = { id: "shared", tooltip: "Shared", icon: 1 };
    let clicked = "";
    ctx.gui.mountChatbarButton({ ...options, onClick: () => {} });
    other.gui.mountChatbarButton({ ...options, onClick: () => (clicked += "other chat, ") });
    ctx.gui.updateChatbarButton({ id: "shared", active: true });
    ctx.gui.mountTitleBarButton({ ...options, onClick: () => {} });
    other.gui.mountTitleBarButton({ ...options, onClick: () => (clicked += "other title") });
    ctx.gui.updateTitleBarButton({ id: "shared", active: true });
    drawOthers();
    const { tooltip, active, handler_id } = host.state.chatbarButtons.get("shared")!;
    expect([tooltip, active]).toEqual(["Shared", true]);
    expect(click(handler_id)).toBe(true);
    expect(click(host.titleBar.buttons.get("shared")!.handler_id)).toBe(true);
    expect(clicked).toBe("other chat, other title");

    other.gui.unmountTitleBarButton("shared");
    ctx.gui.updateTitleBarButton({ id: "shared", active: false });
    expect(host.titleBar.buttons.size).toBe(0);
  });

  test("clearAll releases chatbar and title bar button handlers and prevents resurrection on update", () => {
    ctx.gui.mountChatbarButton({ id: "chat", tooltip: "Chat", icon: 1, onClick: () => {} });
    ctx.gui.mountTitleBarButton({
      id: "title",
      tooltip: "Title",
      icon: 1,
      onClick: () => {},
      onClickOutside: () => {},
    });
    expect(host.state.chatbarButtons.size).toBe(1);
    expect(host.titleBar.buttons.size).toBe(1);

    ctx.gui.clearAll();
    expect(host.state.chatbarButtons.size).toBe(0);
    expect(host.titleBar.buttons.size).toBe(0);

    ctx.gui.updateChatbarButton({ id: "chat", active: true, onClick: () => {} });
    ctx.gui.updateTitleBarButton({ id: "title", active: true, onClick: () => {}, onClickOutside: () => {} });
    expect(host.state.chatbarButtons.size).toBe(0);
    expect(host.titleBar.buttons.size).toBe(0);

    const left = drawOthers();
    expect(left()).toEqual([]);
  });

  test("keybinds stay bounded across 2,500 register and dispose cycles and release on unregisterAll", () => {
    for (let round = 0; round < 2500; round++) {
      const dispose = ctx.keybinds.register(
        { action_id: `action-${round % 5}`, label: "Action", shortcut: "ctrl-shift-k" },
        () => {},
      );
      dispose();
    }
    expect(host.state.keybinds.length).toBe(0);
    expect(handlers()).toBeLessThan(2010);

    const before = allocateHandlerId();
    ctx.keybinds.register({ action_id: "kept-a", label: "A", shortcut: "alt-1" }, () => {});
    ctx.keybinds.register({ action_id: "kept-b", label: "B", shortcut: "alt-2" }, () => {});
    ctx.keybinds.unregisterAll();
    expect(host.state.keybinds.length).toBe(0);
    const left = drawOthers();
    expect(left().filter((id) => id >= before)).toEqual([]);
  });

  test("account.markAllRead unregisters its one-shot handler on completion and on synchronous throw", () => {
    const baseline = handlers();
    let completed = 0;
    for (let round = 0; round < 2500; round++) {
      ctx.account.markAllRead({ dms: true, mutedServers: false }, (marked) => {
        if (marked?.servers === 1 && marked?.dms === 2) completed += 1;
      });
      const lastAction = host.account.actions.at(-1);
      if (!lastAction || !("markAllRead" in lastAction)) throw new Error("expected markAllRead action");
      const { handlerId } = lastAction.markAllRead;
      expect(host.state.uiHandlers.has(handlerId)).toBe(true);
      host.fireUiEvent(handlerId, { Input: JSON.stringify({ servers: 1, dms: 2 }) });
      expect(host.state.uiHandlers.has(handlerId)).toBe(false);
    }
    expect(completed).toBe(2500);
    expect(handlers()).toBe(baseline);

    const { markAllRead } = host.raw.account;
    host.raw.account.markAllRead = () => {
      throw new Error("markAllRead failed");
    };
    expect(() => ctx.account.markAllRead({}, () => {})).toThrow("markAllRead failed");
    host.raw.account.markAllRead = markAllRead;
    expect(handlers()).toBe(baseline);
  });
});

describe("handlers of decorated rows", () => {
  const rowName = (row: number) => `row-${100000000000000000n + BigInt(row)}`;
  const see = (row: number) => host.decorate.show(rowName(row)).flat();

  test("do not pile up when the same rows are drawn again", () => {
    const clicked: string[] = [];
    const rows = ctx.gui.decorate("row-", (id) => button(() => clicked.push(id)));
    for (let row = 0; row < 50; row++) see(row);
    for (let round = 0; round < 1000; round++) rows.refresh();
    expect(handlers()).toBeLessThan(2200);
    for (let row = 0; row < 50; row++) expect(click(idsIn(see(row))[0])).toBe(true);
    expect(clicked.length).toBe(50);
  });

  test("rows that Discord still knows stay clickable while thousands go by", () => {
    const clicked: string[] = [];
    let drawn = 0;
    const rows = ctx.gui.decorate("row-", (id) => {
      drawn++;
      return button(() => clicked.push(id));
    });
    for (let row = 0; row < 9000; row++) {
      see(row);
      if (row % 64 === 0) {
        for (let pinned = 0; pinned < 20; pinned++) see(pinned);
      }
    }
    expect(handlers()).toBeLessThan(3200);
    expect(drawn).toBeLessThan(20_000);
    const shown = idsIn(host.decorate.shownNodes);
    expect(shown.length).toBeGreaterThan(767);
    expect(shown.filter((id) => !host.state.uiHandlers.has(id))).toEqual([]);
    clicked.length = 0;
    for (let pinned = 0; pinned < 20; pinned++) click(idsIn(see(pinned))[0]);
    expect(clicked.length).toBe(20);

    rows.stop();
    const left = drawOthers(5000);
    expect(left()).toEqual([]);
  });

  test("a tree that comes back together with other rows can be clicked", () => {
    let clicked = 0;
    let isBack = true;
    const tree = button(() => clicked++);
    const rows = ctx.gui.decorate("row-", (id) => (id === rowName(2).slice(4) ? (isBack ? tree : null) : button(() => {})));
    for (let row = 1; row < 4; row++) see(row);
    isBack = false;
    rows.refresh();
    drawOthers();
    isBack = true;
    rows.refresh();
    expect(click(idsIn(see(2))[0])).toBe(true);
    expect(clicked).toBe(1);
  });

  test("clearing everything and starting again leaves nothing behind", () => {
    let removed = 0;
    const { removeDecorator } = host.raw.gui!;
    host.raw.gui!.removeDecorator = (id) => {
      removed++;
      removeDecorator(id);
    };
    for (let round = 0; round < 300; round++) {
      ctx.gui.clearAll();
      ctx.gui.decorate("row-", () => button(() => {}));
      for (let row = 0; row < 50; row++) see(row);
    }
    expect(removed).toBe(299);
    expect(idsIn(host.decorate.shownNodes).every(click)).toBe(true);
    const left = drawOthers();
    expect(left().length).toBe(51);
  });

  test("a question that arrives after the end is not answered", () => {
    let drawn = 0;
    const rows = ctx.gui.decorate("row-", () => {
      drawn++;
      return button(() => {});
    });
    const [listener] = host.decorate.listeners;
    rows.stop();
    host.state.uiHandlers.get(listener)!(JSON.stringify({ Submit: '["100000000000000001"]' }));
    expect(drawn).toBe(0);
    const left = drawOthers();
    expect(left()).toEqual([]);
  });

  test("stopping while drawing leaves nothing behind", () => {
    const rows = ctx.gui.decorate("row-", () => {
      if (isStopping) rows.stop();
      return button(() => {});
    });
    let isStopping = false;
    for (let row = 0; row < 40; row++) see(row);
    const [listener] = host.decorate.listeners;
    isStopping = true;
    const ids = Array.from({ length: 40 }, (_, row) => rowName(row).slice(4));
    host.state.uiHandlers.get(listener)!(JSON.stringify({ Submit: JSON.stringify(ids) }));
    const left = drawOthers();
    expect(left()).toEqual([]);
  });

  test("a row that is asked for twice at once is drawn once", () => {
    let drawn = 0;
    ctx.gui.decorate("row-", () => {
      drawn++;
      return button(() => {});
    });
    see(1);
    const [listener] = host.decorate.listeners;
    const id = rowName(1).slice(4);
    host.state.uiHandlers.get(listener)!(JSON.stringify({ Submit: JSON.stringify([id, id]) }));
    expect(drawn).toBe(2);
    const left = drawOthers();
    expect(left().length).toBe(2);
  });

  test("rows without anything to click cost nothing", () => {
    ctx.gui.decorate("row-", () => ui.text("hi"));
    for (let row = 0; row < 5000; row++) see(row);
    expect(handlers()).toBe(1);
  });
});

test("an older Sunrise without offEvent works as before", () => {
  const { offEvent, ...slots } = host.raw.slots;
  host.raw.slots = slots as typeof host.raw.slots;
  let refreshes = 0;
  const { refreshDecorations } = host.raw.gui!;
  host.raw.gui!.refreshDecorations = (...args) => {
    refreshes++;
    refreshDecorations(...args);
  };
  const clicked: string[] = [];
  const rows = ctx.gui.decorate("row-", (id) => button(() => clicked.push(id)));
  for (let row = 0; row < 4000; row++) host.decorate.show(`row-${100000000000000000n + BigInt(row)}`);
  for (let round = 0; round < 50; round++) ctx.gui.append("place", button(() => {}), "mine");
  const shown = idsIn(host.decorate.shownNodes);
  expect(shown.every((id) => host.state.uiHandlers.has(id))).toBe(true);
  expect(refreshes).toBe(0);
  rows.stop();
});

test("whatever a plugin does, all that is shown can be clicked and nothing else piles up", () => {
  let seed = 20261224;
  const random = (below: number) => {
    seed = (Math.imul(seed, 1103515245) + 12345) >>> 0;
    return (seed >>> 8) % below;
  };
  const pick = <T>(list: T[]): T => list[random(list.length)];
  const names = ["a", "b", "c", "d"];
  const shared = names.map((name) => button(() => {}, name));
  const everBound = new Set<number>();
  const { onEvent } = host.raw.slots;
  host.raw.slots.onEvent = (id, handler) => {
    everBound.add(id);
    onEvent(id, handler);
  };
  const own = allocateHandlerId();
  ctx.slots.onEvent(own, () => {});
  const tree = () =>
    pick([
      () => button(() => {}),
      () => pick(shared),
      () => ui.column({}, button(() => {}), pick(shared), ui.text("text")),
      () => ui.row({ onClick: own }),
      () => ui.text("nothing to click"),
    ])();
  const onClick = () => pick<number | (() => void)>([own, () => {}]);
  const undo: (() => void)[] = [];
  const clients = [ctx, createSunriseClient("drawer", "drawer")];
  const gui = () => pick(clients).gui;
  const decorate = (name: string) => gui().decorate(`${name}-`, () => tree());
  const rows = names.map((name) => ({ name, decorator: decorate(name) }));
  const latest = <T, K extends keyof T>(list: T[], key: K) => [...new Map(list.map((item) => [item[key], item])).values()];
  const sections = new Set<string>();
  const items = new Set<string>();

  const actions: (() => void)[] = [
    () => undo.push(gui().append("place", tree(), pick(names))),
    () => undo.push(gui().prepend("place", tree(), pick(names))),
    () => undo.push(gui().replaceChildren("place", tree(), pick(names))),
    () => gui().removeRule(pick(names)),
    () => undo.push(pick(clients).slots.mount(pick(["one", "two"]) as never, pick(names), tree())),
    () => pick(clients).slots.unmount(pick(["one", "two"]) as never, pick([...names, undefined])),
    () => undo.push(gui().mountChatbarButton({ id: pick(names), tooltip: "", icon: 1, onClick: onClick() })),
    () => gui().updateChatbarButton({ id: pick(names), active: true, onClick: pick([undefined, onClick()]) }),
    () => undo.push(gui().mountTitleBarButton({ id: pick(names), tooltip: "", icon: 1, onClick: onClick() })),
    () => gui().updateTitleBarButton({ id: pick(names), onClickOutside: pick([null, () => {}]) }),
    () => undo.push(gui().openModal({ id: pick(names), title: "", body: tree(), footer: tree(), onClose() {} })),
    () => gui().closeModal(pick([...names, undefined])),
    () => {
      const id = pick(names);
      sections.add(id);
      gui().registerSettingsSection({ id, title: "", tree: tree() });
    },
    () => {
      const id = pick(names);
      items.add(id);
      gui().addContextMenuItem({ id, label: "", onClick: onClick() });
    },
    () => pick(rows).decorator.refresh(),
    () => pick(rows).decorator.refresh(String(100000000000000000n + BigInt(random(30)))),
    () => host.decorate.show(`${pick(names)}-${100000000000000000n + BigInt(random(30))}`),
    () => {
      const row = pick(rows);
      row.decorator.stop();
      row.decorator = decorate(row.name);
    },
    () => {
      if (random(10) > 0) return;
      gui().clearAll();
      for (const row of rows) row.decorator = decorate(row.name);
    },
    () => undo.length > 0 && undo.splice(random(undo.length), 1)[0](),
  ];

  const shown = () => {
    const { guiRules, mountedTargets, chatbarButtons, modals, settingsSections, contextMenuItems } = host.state;
    const nodes = [
      ...[...guiRules.values()].flatMap(({ payload }) => payload ?? []),
      ...[...mountedTargets.values()].flatMap((slot) => slot.nodes),
      ...[...modals.values()].flatMap((modal) => [...modal.body_nodes, ...(modal.footer_nodes ?? [])]),
      ...latest(settingsSections, "section_id").flatMap((section) => section.nodes),
      ...host.decorate.shownNodes,
    ];
    const ids = [
      own,
      ...idsIn(nodes),
      ...[...chatbarButtons.values()].map((it) => it.handler_id),
      ...[...host.titleBar.buttons.values()].flatMap((it) => [it.handler_id, it.outside_handler_id ?? own]),
      ...[...modals.values()].map((modal) => modal.on_close ?? own),
      ...latest(contextMenuItems, "item_id").map((item) => item.handler_id),
      ...host.decorate.listeners,
    ];
    return new Set(ids.filter((id) => everBound.has(id)));
  };

  for (let step = 0; step < 6000; step++) {
    pick(actions)();
    const dead = [...shown()].filter((id) => !host.state.uiHandlers.has(id));
    if (dead.length > 0) throw new Error(`step ${step}: ${dead} can no longer be clicked`);
    if (handlers() > 2700) throw new Error(`step ${step}: ${handlers()} handlers`);
  }
  const last = [...shown()].sort((a, b) => a - b);
  const left = drawOthers(3000);
  expect(left().sort((a, b) => a - b)).toEqual(last);
});
