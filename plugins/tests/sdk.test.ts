import { describe, expect, test } from "bun:test";
import {
  DISCORD_EPOCH,
  Fragment,
  OptionType,
  allocateHandlerId,
  bindLocal,
  bindSetting,
  createSunriseClient,
  definePlugin,
  definePluginSettings,
  expr,
  flattenTree,
  h,
  normalizeEdges,
  parseColor,
  replaceTreeOp,
  resetHandlerIds,
  setSunriseHost,
  snowflakeDeltaMs,
  snowflakeTimestampMs,
  toPluginSettingDefs,
  ui,
} from "@sunrise/sdk";
import { jsx } from "@sunrise/sdk/jsx-runtime";
import { menuTarget } from "./mock-api/context-menu.ts";
import { createMockHost } from "./mock-host.ts";

describe("@sunrise/sdk", () => {
  test("builds serde-compatible TemplateExpr AST nodes", () => {
    const cond = expr.gte(expr.meta("latencyMs"), expr.mul(expr.setting("thresholdSec"), 1000));
    expect(cond).toEqual({
      Gte: [
        { Meta: "latencyMs" },
        { Mul: [{ Setting: "thresholdSec" }, { Const: { Int: 1000 } }] },
      ],
    });
    const text = expr.formatDecimal(expr.div(expr.meta("latencyMs"), 1000), 1, "s");
    expect(text).toEqual({
      FormatDecimal: {
        value: { Div: [{ Meta: "latencyMs" }, { Const: { Int: 1000 } }] },
        precision: 1,
        suffix: "s",
      },
    });
  });

  test("flattens VNode and JSX h/Fragment trees into flat UiNode arrays", () => {
    let clicked = 0;
    const tree = h(
      "row",
      { className: "wrap bar", style: { gap: 4, padding: [2, 6], bg: "#5865f2" } },
      h(
        Fragment,
        null,
        ui.badge("NEW", { style: { fg: "var(--text-primary)" } }),
        ui.button("Go", { onClick: () => { clicked += 1; } }),
      ),
    );
    const flat = flattenTree(tree);
    expect(flat.root).toBe(1);
    expect(flat.nodes.length).toBe(3);
    const btn = flat.nodes.find((n) => typeof n.widget_type === "object" && "Button" in n.widget_type);
    expect(btn?.on_click).not.toBeNull();
    flat.handlers.get(btn!.on_click!)?.("Click");
    expect(clicked).toBe(1);
    expect(parseColor("rgba(10, 20, 30, 0.5)")).toEqual({ Rgba: [10, 20, 30, 128] });
  });

  test("computes Discord snowflake timestamps and deltas accurately", () => {
    const t0 = DISCORD_EPOCH + 1_000_000n;
    const t1 = t0 + 2_500n;
    const s0 = String((t0 - DISCORD_EPOCH) << 22n);
    const s1 = String((t1 - DISCORD_EPOCH) << 22n);
    expect(snowflakeTimestampMs(s0)).toBe(t0);
    expect(snowflakeDeltaMs(s0, s1)).toBe(2500);
  });

  test("manages plugin settings, lifecycle, and managed CSS removal", () => {
    const host = createMockHost("sample-plugin");
    const settings = definePluginSettings({
      enabled: { type: OptionType.BOOLEAN, default: true },
      label: { type: OptionType.STRING, default: "hi" },
    });
    const plugin = definePlugin({
      name: "SamplePlugin",
      description: "Test plugin",
      settings,
      managedStyle: ".sample { opacity: 1; }",
      start(ctx) {
        ctx.notices.info(settings.store.label);
      },
    });
    plugin.start();
    expect(host.state.styles.has("sample-plugin.managed")).toBe(true);
    expect(host.state.settingsSchemas.length).toBe(2);
    expect(host.state.notices[0]?.message).toBe("hi");
    plugin.onSettingChange?.("label", "bye");
    expect(settings.store.label).toBe("bye");
    plugin.stop();
    expect(host.state.styles.has("sample-plugin.managed")).toBe(false);
    host.cleanup();
  });

  test("serializes OptionType.BIGINT and nested bigint defaults without throwing during plugin startup", () => {
    const host = createMockHost("bigint-plugin");
    const settings = definePluginSettings({
      snowflake: { type: OptionType.BIGINT, default: 1234567890123456789n },
      negative: { type: OptionType.BIGINT, default: -42n },
      unsetBigInt: { type: OptionType.BIGINT },
      customNested: {
        type: OptionType.CUSTOM,
        default: { id: 9007199254740993n, tags: [1n, 2n] },
      },
      customFunc: {
        type: OptionType.CUSTOM,
        default: () => {},
      },
    });

    const defs = toPluginSettingDefs(settings.def);
    const byKey = Object.fromEntries(defs.map((d) => [d.key, d]));
    expect(byKey.snowflake?.option_type).toBe("Integer");
    expect(byKey.snowflake?.default_json).toBe("1234567890123456789");
    expect(byKey.negative?.default_json).toBe("-42");
    expect(byKey.unsetBigInt?.default_json).toBe("null");
    expect(byKey.customNested?.default_json).toBe('{"id":"9007199254740993","tags":["1","2"]}');
    expect(byKey.customFunc?.default_json).toBe("null");

    const plugin = definePlugin({
      id: "bigint-plugin",
      name: "BigIntPlugin",
      description: "Verifies BIGINT defaults serialize cleanly during start()",
      settings,
    });
    expect(() => plugin.start()).not.toThrow();
    expect(host.state.settingsSchemas).toHaveLength(5);
    expect(host.state.settingsSchemas.find((d) => d.key === "snowflake")?.default_json).toBe(
      "1234567890123456789",
    );
    plugin.stop();
    host.cleanup();
  });

  test("ignores inherited Object.prototype keys in definePlugin.onSettingChange", () => {
    const host = createMockHost("proto-plugin");
    const settings = definePluginSettings({
      enabled: { type: OptionType.BOOLEAN, default: true },
    });
    const observed: Array<[string, unknown]> = [];
    settings.onChange((key, value) => observed.push([key, value]));

    const plugin = definePlugin({
      id: "proto-plugin",
      name: "ProtoPlugin",
      description: "Verifies prototype keys are ignored by onSettingChange",
      settings,
    });
    plugin.start();

    for (const protoKey of ["toString", "valueOf", "constructor"]) {
      plugin.onSettingChange?.(protoKey, "polluted");
      expect(Object.hasOwn(settings.plain, protoKey)).toBe(false);
    }
    expect(observed).toEqual([]);

    plugin.onSettingChange?.("enabled", false);
    expect(settings.store.enabled).toBe(false);
    expect(observed).toEqual([["enabled", false]]);

    plugin.stop();
    host.cleanup();
  });

  test("handles exceptions thrown in start() and stop() cleanup callbacks", () => {
    const host = createMockHost("throw-plugin");
    let shouldThrowStart = true;
    let stopHookCalls = 0;
    const throwingStart = definePlugin({
      id: "throw-start",
      name: "ThrowStart",
      description: "Throws inside start()",
      managedStyle: ".throw-start { display: block; }",
      start() {
        if (shouldThrowStart) {
          throw new Error("boom in start");
        }
      },
      stop() {
        stopHookCalls += 1;
      },
    });
    expect(() => throwingStart.start()).toThrow("boom in start");
    expect(host.state.styles.has("throw-start.managed")).toBe(false);

    // Retry succeeds cleanly and mounts managedStyle without leaked state.
    shouldThrowStart = false;
    expect(() => throwingStart.start()).not.toThrow();
    expect(host.state.styles.has("throw-start.managed")).toBe(true);
    throwingStart.stop();
    expect(host.state.styles.has("throw-start.managed")).toBe(false);
    expect(stopHookCalls).toBe(1);

    let cleanupCalls = 0;
    let stopAfterCleanupCalls = 0;
    const throwingCleanup = definePlugin({
      id: "throw-cleanup",
      name: "ThrowCleanup",
      description: "Throws inside stop() cleanup callback",
      managedStyle: ".throw-cleanup { display: block; }",
      start() {
        return () => {
          cleanupCalls += 1;
          throw new Error("boom in cleanup");
        };
      },
      stop() {
        stopAfterCleanupCalls += 1;
      },
    });
    throwingCleanup.start();
    expect(host.state.styles.has("throw-cleanup.managed")).toBe(true);
    expect(() => throwingCleanup.stop()).toThrow("boom in cleanup");
    expect(cleanupCalls).toBe(1);
    // cleanup was cleared in finally, so a subsequent stop() completes managedStyle removal and def.stop() without re-throwing.
    expect(() => throwingCleanup.stop()).not.toThrow();
    expect(cleanupCalls).toBe(1);
    expect(host.state.styles.has("throw-cleanup.managed")).toBe(false);
    expect(stopAfterCleanupCalls).toBe(1);
    host.cleanup();
  });

  test("supports repeated stop() to start() remount cycles cleanly", () => {
    const host = createMockHost("remount-plugin");
    const settings = definePluginSettings({
      count: { type: OptionType.NUMBER, default: 1 },
    });
    let starts = 0;
    let cleanups = 0;
    let stops = 0;

    const plugin = definePlugin({
      id: "remount-plugin",
      name: "RemountPlugin",
      description: "Verifies repeated stop() -> start() remount cycles",
      settings,
      managedStyle: ".remount { opacity: 1; }",
      start(ctx) {
        starts += 1;
        const offCmd = ctx.commands.register(
          { name: "remount-ping", description: "Ping", options: [] },
          () => ({ ok: true, reply_text: `pong-${starts}`, send_content: null }),
        );
        return () => {
          cleanups += 1;
          offCmd();
        };
      },
      stop() {
        stops += 1;
      },
    });

    for (let cycle = 1; cycle <= 3; cycle += 1) {
      plugin.start();
      expect(starts).toBe(cycle);
      expect(host.state.styles.has("remount-plugin.managed")).toBe(true);
      expect(host.state.commands.has("remount-ping")).toBe(true);
      expect(host.runCommand("remount-ping").reply_text).toBe(`pong-${cycle}`);

      plugin.stop();
      expect(cleanups).toBe(cycle);
      expect(stops).toBe(cycle);
      expect(host.state.styles.has("remount-plugin.managed")).toBe(false);
      expect(host.state.commands.size).toBe(0);
    }

    // Calling stop() when already stopped does not re-run cleanup.
    plugin.stop();
    expect(cleanups).toBe(3);
    expect(stops).toBe(4);
    host.cleanup();
  });

  test("undoing a command leaves the others", () => {
    const host = createMockHost("undo-tester");
    const [ctx, other] = [createSunriseClient("undo-tester"), createSunriseClient("undo-tester")];
    const add = (name: string, reply: string, { commands } = ctx) =>
      commands.register({ name, description: name, options: [] }, () => reply);
    const names = () => [...host.state.commands.keys()].sort();

    const undoOne = add("one", "one");
    const undoTwo = add("/Two", "two");
    add("three", "three", other);
    undoOne();
    undoOne();
    expect(names()).toEqual(["/Two", "three"]);
    expect(host.runCommand("three").reply_text).toBe("three");

    add("two", "new two");
    undoTwo();
    expect(host.runCommand("two").reply_text).toBe("new two");

    ctx.commands.unregisterAll();
    const undoFour = add("four", "four");
    expect(names()).toEqual(["four"]);
    undoFour();
    expect(names()).toEqual([]);
    host.cleanup();
  });

  test("exposes universal programmatic GUI mutations, chatbar buttons and SVG assets", () => {
    const host = createMockHost("gui-tester");
    let clicks = 0;
    const offAppend = ui.gui.append("#message-time-42", ui.badge("+1.2s"), "rule-1");
    const offStyle = ui.gui.patchStyle("[id^=\"message-content-\"]", { opacity: 0.7 }, "rule-2");
    const offHide = ui.gui.hide("#nitro-upsell", "rule-3");
    ui.gui.registerSvgAsset("icons/custom-test.svg", "<svg viewBox=\"0 0 24 24\"></svg>");
    const offBtn = ui.gui.addChatbarButton({
      id: "btn-test",
      tooltip: "Toggle Test",
      iconId: 287,
      activeIconId: 290,
      active: true,
      onClick: () => {
        clicks += 1;
      },
    });

    expect(host.state.guiRules.size).toBe(3);
    expect(host.state.svgAssets.has("icons/custom-test.svg")).toBe(true);
    expect(host.state.chatbarButtons.has("btn-test")).toBe(true);

    const btn = host.state.chatbarButtons.get("btn-test");
    host.fireUiEvent(btn.handler_id, "Click");
    expect(clicks).toBe(1);

    offAppend();
    offStyle();
    offHide();
    offBtn();
    expect(host.state.guiRules.size).toBe(0);
    expect(host.state.chatbarButtons.size).toBe(0);
    host.cleanup();
  });

  test("exposes generic SVG icon, anchored chatbar button lifecycle, and endpoint rules", () => {
    const host = createMockHost("generic-tester");
    const client = definePlugin({
      name: "GenericTester",
      description: "Verifies Wave 5 generic plugin primitives",
      start(ctx) {
        let clicks = 0;
        const iconA = ctx.gui.registerSvgIcon("eye", "<svg viewBox=\"0 0 24 24\"></svg>");
        const iconB = ctx.gui.registerSvgIcon("eye-off", "<svg viewBox=\"0 0 24 24\"></svg>");
        expect(iconA).toBe("sunrise/icons/generic-tester/eye.svg");
        expect(iconB).toBe("sunrise/icons/generic-tester/eye-off.svg");
        expect(host.state.svgAssets.has(iconA)).toBe(true);
        expect(host.state.svgAssets.has(iconB)).toBe(true);

        const unmount = ctx.gui.mountChatbarButton({
          id: "generic-btn",
          anchor: "left-of-gift",
          icon: iconA,
          activeIcon: iconB,
          active: true,
          tooltip: "ON",
          onClick: () => {
            clicks += 1;
          },
        });
        const removeRule = ctx.net.setEndpointRule({
          id: "generic-rule",
          method: "post",
          pathPattern: "/channels/*/typing",
          action: "drop",
        });

        expect(host.state.chatbarButtons.get("generic-btn")?.anchor).toBe("left-of-gift");
        expect(host.state.endpointRules.get("generic-rule")?.method).toBe("POST");
        expect(host.state.endpointRules.get("generic-rule")?.action).toBe("drop");

        const btn = host.state.chatbarButtons.get("generic-btn");
        host.fireUiEvent(btn.handler_id, "Click");
        expect(clicks).toBe(1);

        ctx.gui.updateChatbarButton({ id: "generic-btn", active: false, tooltip: "OFF" });
        const updated = host.state.chatbarButtons.get("generic-btn");
        expect(updated.active).toBe(false);
        expect(updated.tooltip).toBe("OFF");
        expect(updated.svg_asset_path).toBe(iconA);
        expect(updated.active_svg_asset_path).toBe(iconB);
        expect(updated.handler_id).toBe(btn.handler_id);

        return () => {
          unmount();
          removeRule();
        };
      },
    });
    client.start();
    client.stop();
    expect(host.state.chatbarButtons.size).toBe(0);
    expect(host.state.endpointRules.size).toBe(0);
    host.cleanup();
  });

  test("builds native component VNodes and opens/closes plugin modals with non-overlapping node IDs", () => {
    const host = createMockHost("modal-tester");
    let selectedTab = "general";
    let selectedOption = "a";
    let switchVal = false;
    let inputVal = "";
    let sliderVal = 25;
    let clicks = 0;
    let closedCount = 0;

    const modalBody = ui.card(
      { title: "Settings Card", subtitle: "Native layout" },
      ui.tabs({
        tabs: [
          { id: "general", label: "General", badge: 2 },
          { id: "advanced", label: "Advanced" },
        ],
        activeId: selectedTab,
        onChange: (id) => {
          selectedTab = id;
        },
      }),
      ui.switch({
        label: "Enable feature",
        description: "Toggle native switch",
        checked: false,
        onChange: (ev) => {
          if (typeof ev === "object" && "Toggle" in ev) switchVal = ev.Toggle;
        },
      }),
      ui.select({
        selected: "a",
        options: [
          { label: "Alpha", value: "a" },
          { label: "Beta", value: "b" },
        ],
        onChange: (ev) => {
          if (typeof ev === "object" && "Select" in ev) selectedOption = ev.Select;
        },
      }),
      ui.textInput({
        value: "hi",
        placeholder: "Type here",
        onChange: (ev) => {
          if (typeof ev === "object" && "Input" in ev) inputVal = ev.Input;
        },
      }),
      ui.slider({
        value: 25,
        min: 0,
        max: 100,
        step: 5,
        onChange: (ev) => {
          if (typeof ev === "object" && "Slider" in ev) sliderVal = ev.Slider;
        },
      }),
      ui.button({
        label: "Apply",
        variant: "primary",
        icon: "CheckmarkSmall",
        onClick: () => {
          clicks += 1;
        },
      }),
    );

    const footer = ui.row({}, ui.button({ label: "Done", variant: "secondary", onClick: () => { clicks += 1; } }));
    const close = ui.gui.openModal({
      id: "demo-modal",
      title: "Demo Modal",
      subtitle: "Configure options",
      size: "md",
      body: modalBody,
      footer,
      onClose: () => {
        closedCount += 1;
      },
    });

    const spec = host.state.modals.get("demo-modal");
    expect(spec).toBeDefined();
    expect(spec.title).toBe("Demo Modal");
    expect(spec.subtitle).toBe("Configure options");
    expect(spec.size).toBe("md");
    expect(spec.body_root).toBe(1);
    const bodyIds = new Set<number>(spec.body_nodes.map((n: any) => n.id));
    for (const fNode of spec.footer_nodes) {
      expect(bodyIds.has(fNode.id)).toBe(false);
    }

    const tabsNode = spec.body_nodes.find(
      (n: any) => typeof n.widget_type === "object" && "Tabs" in n.widget_type,
    );
    expect(tabsNode.widget_type.Tabs.items.length).toBe(2);
    host.fireUiEvent(tabsNode.on_change, { TabChange: "advanced" });
    expect(selectedTab).toBe("advanced");

    const toggleNode = spec.body_nodes.find((n: any) => typeof n.widget_type === "object" && "Toggle" in n.widget_type);
    host.fireUiEvent(toggleNode.on_change, { Toggle: true });
    expect(switchVal).toBe(true);

    const selectNode = spec.body_nodes.find((n: any) => typeof n.widget_type === "object" && "Select" in n.widget_type);
    host.fireUiEvent(selectNode.on_change, { Select: "b" });
    expect(selectedOption).toBe("b");

    const inputNode = spec.body_nodes.find((n: any) => typeof n.widget_type === "object" && "Input" in n.widget_type);
    host.fireUiEvent(inputNode.on_change, { Input: "hello" });
    expect(inputVal).toBe("hello");

    const sliderNode = spec.body_nodes.find((n: any) => typeof n.widget_type === "object" && "Slider" in n.widget_type);
    host.fireUiEvent(sliderNode.on_change, { Slider: 75 });
    expect(sliderVal).toBe(75);

    const applyBtn = spec.body_nodes.find(
      (n: any) => typeof n.widget_type === "object" && "Button" in n.widget_type && n.widget_type.Button.label === "Apply",
    );
    host.fireUiEvent(applyBtn.on_click, "Click");
    expect(clicks).toBe(1);

    host.fireUiEvent(spec.on_close, "Click");
    expect(closedCount).toBe(1);

    close();
    expect(host.state.modals.size).toBe(0);
    host.cleanup();
  });

  test("builds native kit widgets, JSX runtime trees, bindings, and per-target slot unmount", () => {
    const host = createMockHost("kit-tester");
    let checked = false;
    let radioChoice = "compact";

    const jsxTree = jsx("card", {
      title: "Kit Card",
      collapsible: true,
      open: true,
      style: {
        bg: "bg.secondary",
        motion: "Modal",
        hover: { opacity: 0.95 },
        flexGrow: 1,
      },
      children: [
        ui.checkbox({
          checked: false,
          label: "Check",
          tooltip: "Enable option",
          bind: bindSetting("kit-tester", "checkFlag"),
          onChange: (ev) => {
            if (typeof ev === "object" && "Toggle" in ev) checked = ev.Toggle;
          },
        }),
        ui.radio({
          selected: true,
          value: "cozy",
          label: "Cozy",
          bind: bindLocal("panel", "density"),
          onChange: (ev) => {
            if (typeof ev === "object" && "Radio" in ev) radioChoice = ev.Radio;
          },
        }),
        ui.progress({ value: 0.4, label: "Downloading" }),
        ui.spinner(18),
        ui.markdown("**Bold** _item_"),
      ],
    });

    const flat = flattenTree(jsxTree);
    const cardNode = flat.nodes.find((n) => typeof n.widget_type === "object" && "Card" in n.widget_type);
    expect(cardNode?.widget_type).toEqual({
      Card: { title: "Kit Card", subtitle: null, collapsible: true, open: true },
    });
    expect(cardNode?.style.motion).toBe("Modal");
    expect(cardNode?.style.hover?.opacity).toBe(0.95);

    const chkNode = flat.nodes.find((n) => typeof n.widget_type === "object" && "Checkbox" in n.widget_type);
    expect(chkNode?.tooltip).toBe("Enable option");
    expect(chkNode?.bind).toEqual({ Setting: { plugin_id: "kit-tester", key: "checkFlag" } });
    flat.handlers.get(chkNode!.on_change!)?.({ Toggle: true });
    expect(checked).toBe(true);

    const radioNode = flat.nodes.find((n) => typeof n.widget_type === "object" && "Radio" in n.widget_type);
    flat.handlers.get(radioNode!.on_change!)?.({ Radio: "cozy" });
    expect(radioChoice).toBe("cozy");

    const client = definePlugin({
      name: "SlotDisposePlugin",
      id: "slot-dispose",
      description: "Verifies per-target slot unmount",
      start(ctx) {
        const u1 = ctx.slots.mount("message.time", "1001", ui.badge("A"));
        const u2 = ctx.slots.mount("message.time", "1002", ui.badge("B"));
        expect(host.state.mountedTargets.has("message.time:1001")).toBe(true);
        expect(host.state.mountedTargets.has("message.time:1002")).toBe(true);
        u1();
        expect(host.state.mountedTargets.has("message.time:1001")).toBe(false);
        expect(host.state.mountedTargets.has("message.time:1002")).toBe(true);
        expect(host.state.mountedSlots.has("message.time")).toBe(true);
        return () => u2();
      },
    });
    client.start();
    client.stop();
    expect(host.state.mountedTargets.size).toBe(0);
    expect(host.state.mountedSlots.has("message.time")).toBe(false);
    host.cleanup();
  });

  test("a removed shortcut leaves the plugin's others alone", () => {
    const host = createMockHost();
    const pressed: string[] = [];
    const press = () => {
      for (const keybind of host.state.keybinds) host.fireUiEvent(keybind.handler_id);
      return pressed.splice(0);
    };
    const plugin = definePlugin({
      name: "Shortcuts",
      id: "shortcuts",
      description: "Has two shortcuts",
      start(ctx) {
        const offOne = ctx.keybinds.register(
          { action_id: "one", label: "One", shortcut: "ctrl-shift-1" },
          () => pressed.push("one"),
        );
        ctx.keybinds.register(
          { action_id: "two", label: "Two", shortcut: "alt-f2" },
          () => pressed.push("two"),
        );
        expect(press()).toEqual(["one", "two"]);
        offOne();
        expect(press()).toEqual(["two"]);
      },
    });
    plugin.start();
    host.cleanup();
  });

  test("disposing a keybind on one client keeps sibling clients' keybinds registered", () => {
    const host = createMockHost("multi-keybinds");
    const clientA = createSunriseClient("multi-keybinds");
    const clientB = createSunriseClient("multi-keybinds");
    const pressed: string[] = [];
    const press = () => {
      for (const keybind of host.state.keybinds) host.fireUiEvent(keybind.handler_id);
      return pressed.splice(0);
    };

    const offA = clientA.keybinds.register(
      { action_id: "a", label: "A", shortcut: "ctrl-shift-1" },
      () => pressed.push("a"),
    );
    const offB = clientB.keybinds.register(
      { action_id: "b", label: "B", shortcut: "ctrl-shift-2" },
      () => pressed.push("b"),
    );
    expect(press()).toEqual(["a", "b"]);

    offA();
    offA();
    expect(host.state.keybinds.map((k) => k.action_id)).toEqual(["b"]);
    expect(press()).toEqual(["b"]);

    clientA.keybinds.register(
      { action_id: "b", label: "B2", shortcut: "ctrl-shift-2" },
      () => pressed.push("b2"),
    );
    offB();
    const offC = clientB.keybinds.register(
      { action_id: "c", label: "C", shortcut: "ctrl-shift-3" },
      () => pressed.push("c"),
    );
    offC();
    expect(host.state.keybinds.map((k) => k.label)).toEqual(["B2"]);
    expect(press()).toEqual(["b2"]);

    clientB.keybinds.unregisterAll();
    expect(host.state.keybinds.length).toBe(0);
    host.cleanup();
  });

  test("updateChatbarButton does not mount unmounted or cleared buttons", () => {
    const host = createMockHost("chatbar-update");
    const ctx = createSunriseClient("chatbar-update");

    ctx.gui.updateChatbarButton({ id: "missing", tooltip: "Nope", active: true });
    expect(host.state.chatbarButtons.size).toBe(0);

    ctx.gui.mountChatbarButton({ id: "btn", tooltip: "Mounted", icon: 1, onClick: () => {} });
    expect(host.state.chatbarButtons.size).toBe(1);
    ctx.gui.clearAll();
    expect(host.state.chatbarButtons.size).toBe(0);

    ctx.gui.updateChatbarButton({ id: "btn", tooltip: "Still cleared", active: true });
    expect(host.state.chatbarButtons.size).toBe(0);
    host.cleanup();
  });

  test("preserves stateful title bar buttons, chatbar buttons, and unique anonymous rule IDs across ui.gui calls", () => {
    const hostA = createMockHost("gui-facade-a");

    // Title bar button mount + update preserves unspecified fields and handler IDs
    let titleClicks = 0;
    const unmountTitle = ui.gui.mountTitleBarButton({
      id: "tb-btn",
      icon: "icons/Inbox.svg",
      tooltip: "Initial",
      onClick: () => {
        titleClicks += 1;
      },
    });
    const initialTitle = hostA.titleBar.buttons.get("tb-btn")!;
    expect(initialTitle).toBeDefined();

    ui.gui.updateTitleBarButton({ id: "tb-btn", active: true, tooltip: "Updated" });
    const updatedTitle = hostA.titleBar.buttons.get("tb-btn")!;
    expect(updatedTitle).toEqual({ ...initialTitle, active: true, tooltip: "Updated" });
    hostA.fireUiEvent(updatedTitle.handler_id, "Click");
    expect(titleClicks).toBe(1);
    unmountTitle();
    expect(hostA.titleBar.buttons.size).toBe(0);

    // Chatbar button mount + update preserves icon, anchor, and handler IDs
    let chatClicks = 0;
    const iconA = ui.gui.registerSvgIcon("eye", "<svg viewBox=\"0 0 24 24\"></svg>");
    const iconB = ui.gui.registerSvgIcon("eye-off", "<svg viewBox=\"0 0 24 24\"></svg>");
    const unmountChat = ui.gui.mountChatbarButton({
      id: "cb-btn",
      anchor: "left-of-gift",
      icon: iconA,
      activeIcon: iconB,
      active: true,
      tooltip: "Chat ON",
      onClick: () => {
        chatClicks += 1;
      },
    });
    const initialChat = hostA.state.chatbarButtons.get("cb-btn")!;
    ui.gui.updateChatbarButton({ id: "cb-btn", active: false, tooltip: "Chat OFF" });
    const updatedChat = hostA.state.chatbarButtons.get("cb-btn")!;
    expect(updatedChat.active).toBe(false);
    expect(updatedChat.tooltip).toBe("Chat OFF");
    expect(updatedChat.svg_asset_path).toBe(iconA);
    expect(updatedChat.active_svg_asset_path).toBe(iconB);
    expect(updatedChat.handler_id).toBe(initialChat.handler_id);
    hostA.fireUiEvent(updatedChat.handler_id, "Click");
    expect(chatClicks).toBe(1);
    unmountChat();
    expect(hostA.state.chatbarButtons.size).toBe(0);

    // Repeated anonymous ui.gui.append calls allocate distinct rule IDs
    const off1 = ui.gui.append("#slot-1", ui.badge("one"));
    const off2 = ui.gui.append("#slot-2", ui.badge("two"));
    expect(hostA.state.guiRules.size).toBe(2);
    const ruleIdsA = [...hostA.state.guiRules.keys()];
    expect(ruleIdsA[0]).not.toBe(ruleIdsA[1]);
    off1();
    off2();
    expect(hostA.state.guiRules.size).toBe(0);

    // Swapping hosts invalidates the cached client so state never leaks across hosts
    ui.gui.mountTitleBarButton({ id: "leaked", icon: 1, tooltip: "Host A" });
    hostA.cleanup();

    const hostB = createMockHost("gui-facade-b");
    ui.gui.updateTitleBarButton({ id: "leaked", tooltip: "Should not appear on Host B" });
    expect(hostB.titleBar.buttons.size).toBe(0);
    const offB = ui.gui.append("#slot-b", ui.badge("b"));
    expect([...hostB.state.guiRules.keys()]).toEqual(["gui-facade-b:append:1"]);
    offB();
    hostB.cleanup();
  });

  test("executes all five definePlugin dispatch wrappers with implicit and explicit ctx", () => {
    const host = createMockHost("dispatch-plugin");
    const calls: string[] = [];

    const plugin = definePlugin({
      id: "dispatch-plugin",
      name: "DispatchPlugin",
      description: "Exercises all definePlugin dispatch wrappers",
      onGatewayEvent(event, ctx) {
        calls.push(`gw:${event.name}:${ctx.pluginId}`);
        return "Drop";
      },
      onRestRequest(req, ctx) {
        calls.push(`req:${req.method}:${req.path}:${ctx.pluginId}`);
        return { ...req, path: "/mutated" };
      },
      onRestResponse(req, resp, ctx) {
        calls.push(`resp:${req.path}:${resp.status}:${ctx.pluginId}`);
        return { ...resp, status: 201 };
      },
      onUiEvent(handlerId, event, ctx) {
        calls.push(`ui:${handlerId}:${typeof event === "string" ? event : "obj"}:${ctx.pluginId}`);
      },
      onCommand(inv, ctx) {
        calls.push(`cmd:${inv.command_name}:${ctx.pluginId}`);
        return { ok: true, reply_text: "handled", send_content: null };
      },
    });

    const gwOutcome = plugin.onGatewayEvent?.({
      name: "MESSAGE_CREATE",
      domain_id: 1,
      payload_json: "{}",
      seq: 1,
      synthetic: false,
    });
    expect(gwOutcome).toBe("Drop");

    const req = { method: "POST" as const, path: "/orig", headers: {}, body: null };
    const reqOutcome = plugin.onRestRequest?.(req);
    expect(reqOutcome).toEqual({ ...req, path: "/mutated" });

    const resp = { status: 200, headers: {}, body: "{}" };
    const respOutcome = plugin.onRestResponse?.(req, resp);
    expect(respOutcome).toEqual({ ...resp, status: 201 });

    plugin.onUiEvent?.(42, "Click");

    const explicitCtx = createSunriseClient("explicit-ctx");
    const cmdOutcome = plugin.onCommand?.(
      { command_name: "ping", channel_id: "1", guild_id: "2", args_json: "{}" },
      explicitCtx,
    );
    expect(cmdOutcome).toEqual({ ok: true, reply_text: "handled", send_content: null });

    expect(calls).toEqual([
      "gw:MESSAGE_CREATE:dispatch-plugin",
      "req:POST:/orig:dispatch-plugin",
      "resp:/orig:200:dispatch-plugin",
      "ui:42:Click:dispatch-plugin",
      "cmd:ping:explicit-ctx",
    ]);
    host.cleanup();
  });

  test("covers host rest.onResponse, rest HTTP verbs, gui.removeRule/removeChatbarButton, keybinds.unregisterAll, and misc host clients", async () => {
    const host = createMockHost("host-coverage");
    const ctx = createSunriseClient("host-coverage");

    // rest.onResponse: modify response, passthrough null, and disable on dispose
    const offResp = ctx.rest.onResponse((req, resp) => {
      if (req.path === "/rewrite") return { ...resp, status: 202, body: '{"ok":true}' };
      return null;
    });
    const reqRewrite = { method: "GET" as const, path: "/rewrite", headers: {}, body: null };
    const reqPass = { method: "GET" as const, path: "/pass", headers: {}, body: null };
    const origResp = { status: 200, headers: {}, body: "{}" };
    expect(host.emitRestResponse(reqRewrite, origResp)).toEqual({
      status: 202,
      headers: {},
      body: '{"ok":true}',
    });
    expect(host.emitRestResponse(reqPass, origResp)).toEqual(origResp);
    offResp();
    expect(host.emitRestResponse(reqRewrite, origResp)).toEqual(origResp);

    // rest.send + convenience verbs (get, post, put, patch, delete)
    host.state.restResponder = (req) => ({ status: 200, headers: {}, body: JSON.stringify({ m: req.method, p: req.path }) });
    expect((await ctx.rest.get("/items", { "X-Test": "1" })).status).toBe(200);
    expect((await ctx.rest.post("/items", { a: 1 })).status).toBe(200);
    expect((await ctx.rest.put("/items/1", "raw-body")).status).toBe(200);
    expect((await ctx.rest.patch("/items/1", { b: 2 })).status).toBe(200);
    expect((await ctx.rest.delete("/items/1")).status).toBe(200);
    expect(host.state.sentRest.map((r) => r.method)).toEqual(["GET", "POST", "PUT", "PATCH", "DELETE"]);

    // gui.removeRule & gui.removeChatbarButton
    ctx.gui.append("#target", ui.text("hi"), "explicit-rule");
    expect(host.state.guiRules.has("explicit-rule")).toBe(true);
    ctx.gui.removeRule("explicit-rule");
    expect(host.state.guiRules.has("explicit-rule")).toBe(false);

    ctx.gui.addChatbarButton({ id: "explicit-btn", tooltip: "Btn" });
    expect(host.state.chatbarButtons.has("explicit-btn")).toBe(true);
    ctx.gui.removeChatbarButton("explicit-btn");
    expect(host.state.chatbarButtons.has("explicit-btn")).toBe(false);

    // keybinds.unregisterAll
    ctx.keybinds.register({ action_id: "k1", label: "K1", shortcut: "ctrl-1" }, () => {});
    ctx.keybinds.register({ action_id: "k2", label: "K2", shortcut: "ctrl-2" }, () => {});
    expect(host.state.keybinds).toHaveLength(2);
    ctx.keybinds.unregisterAll();
    expect(host.state.keybinds).toHaveLength(0);

    // meta, secrets, rpc, slots.mountTemplate/status, store.stats
    ctx.meta.set("100", "score", 99);
    expect(ctx.meta.get<number>("100", "score")).toBe(99);
    expect(ctx.meta.snapshot("100")).toEqual({ score: 99 });
    ctx.meta.remove("100", "score");
    expect(ctx.meta.get("100", "score")).toBeNull();
    ctx.meta.set("100", "flag", true);
    ctx.meta.clear();
    expect(ctx.meta.snapshot("100")).toEqual({});

    ctx.secrets.set("tok", "secret-val");
    expect(ctx.secrets.get("tok")).toBe("secret-val");
    ctx.secrets.delete("tok");
    expect(ctx.secrets.get("tok")).toBeNull();

    ctx.rpc.setActivity({ name: "Coding" });
    expect(host.state.rpcActivity).toEqual({ name: "Coding" });
    ctx.rpc.clearActivity();
    expect(host.state.rpcActivity).toBeNull();

    const unmountTpl = ctx.slots.mountTemplate("message.time", {
      when: expr.bool(true),
      badgeText: expr.str("ok"),
      onClick: () => {},
    });
    expect(host.state.templates).toHaveLength(1);
    expect(ctx.slots.status("message.time")).toBe("ActiveNative");
    unmountTpl();

    expect(ctx.store.stats()?.users).toBe(0);
    host.cleanup();
  });

  test("raw.rest.send returns a Promise and supports deferred and rejected restResponder callbacks", async () => {
    const host = createMockHost("async-rest");
    const ctx = createSunriseClient("async-rest");

    // raw.rest.send returns a Promise resolving to a JSON string
    const rawPromise = host.raw.rest.send("GET", "/ping");
    expect(rawPromise).toBeInstanceOf(Promise);
    expect(JSON.parse(await rawPromise)).toEqual({ status: 200, headers: {}, body: "{}" });

    // Deferred restResponder: request is recorded before settlement, response resolves when deferred settles
    let resolveDeferred!: (resp: { status: number; headers: Record<string, string>; body: string }) => void;
    let settled = false;
    host.state.restResponder = () =>
      new Promise((resolve) => {
        resolveDeferred = resolve;
      });

    const pending = ctx.rest.post("/deferred", { ok: true }).then((resp) => {
      settled = true;
      return resp;
    });

    // Request is recorded immediately before responder settlement
    expect(host.state.sentRest).toHaveLength(2);
    expect(host.state.sentRest[1]).toEqual({
      method: "POST",
      path: "/deferred",
      headers: {},
      body: '{"ok":true}',
    });
    await Promise.resolve();
    expect(settled).toBe(false);

    resolveDeferred({ status: 201, headers: { "x-async": "yes" }, body: '{"created":true}' });
    expect(await pending).toEqual({
      status: 201,
      headers: { "x-async": "yes" },
      body: '{"created":true}',
    });
    expect(settled).toBe(true);

    // Rejected restResponder propagates error through ctx.rest.send
    host.state.restResponder = async () => {
      throw new Error("rest boom");
    };
    await expect(ctx.rest.get("/fail")).rejects.toThrow("rest boom");

    host.cleanup();
  });

  test("forwards all guiFacade methods on ui.gui to the active host", () => {
    const host = createMockHost("facade-coverage");

    const dec = ui.gui.decorate("msg-", () => ui.text("tag"));
    expect(host.decorate.prefixes).toContain("msg-");
    dec.stop();

    expect(ui.gui.canReplaceStatusDots()).toBe(true);
    const statusDots = ui.gui.replaceStatusDots(() => ui.text("dot"));
    statusDots.stop();

    const stopMenu = ui.gui.showMenuTranslate(() => {});
    expect(host.decorate.isMenuTranslateShown).toBe(true);
    stopMenu();

    ui.gui.prepend("#a", ui.text("p"), "f-pre");
    ui.gui.insertBefore("#a", "child", ui.text("i"), "f-ins");
    ui.gui.replaceChildren("#a", ui.text("r"), "f-rep");
    ui.gui.removeChildren("#a", "f-rem");
    expect(host.state.guiRules.size).toBe(4);
    ui.gui.removeRule("f-pre");
    expect(host.state.guiRules.has("f-pre")).toBe(false);

    ui.gui.addChatbarButton({ id: "f-cb1", tooltip: "CB1" });
    ui.gui.removeChatbarButton("f-cb1");
    expect(host.state.chatbarButtons.has("f-cb1")).toBe(false);

    ui.gui.mountChatbarButton({ id: "f-cb2", icon: 1, tooltip: "CB2" });
    ui.gui.unmountChatbarButton("f-cb2");
    expect(host.state.chatbarButtons.has("f-cb2")).toBe(false);

    ui.gui.mountTitleBarButton({ id: "f-tb1", icon: 1, tooltip: "TB1" });
    ui.gui.unmountTitleBarButton("f-tb1");
    expect(host.titleBar.buttons.has("f-tb1")).toBe(false);

    ui.gui.addContextMenuItem({ id: "f-ctx", label: "Inspect", danger: true, onClick: () => {} });
    expect(host.contextMenu.state.items).toHaveLength(1);

    ui.gui.registerSettingsSection({ id: "f-sec", title: "Sec", description: "Desc", tree: ui.text("body") });
    expect(host.state.settingsSections).toHaveLength(1);

    ui.gui.openModal({ id: "f-mod", title: "M", body: ui.text("hi") });
    expect(host.state.modals.has("f-mod")).toBe(true);
    ui.gui.closeModal("f-mod");
    expect(host.state.modals.size).toBe(0);

    ui.gui.clearAll();
    expect(host.state.guiRules.size).toBe(0);
    expect(host.contextMenu.state.items).toHaveLength(0);
    expect(host.state.settingsSections).toHaveLength(0);
    host.cleanup();
  });

  test("covers all expr builders in sdk/expr.ts", () => {
    expect(expr.null()).toEqual({ Const: "Null" });
    expect(expr.const(null)).toEqual({ Const: "Null" });
    expect(expr.const(true)).toEqual({ Const: { Bool: true } });
    expect(expr.const(42)).toEqual({ Const: { Int: 42 } });
    expect(expr.const(3.5)).toEqual({ Const: { Float: 3.5 } });
    expect(expr.const("abc")).toEqual({ Const: { Str: "abc" } });
    expect(expr.const({ Int: 7 })).toEqual({ Const: { Int: 7 } });
    expect(expr.bool(false)).toEqual({ Const: { Bool: false } });
    expect(expr.int(9.9)).toEqual({ Const: { Int: 9 } });
    expect(expr.float(1.25)).toEqual({ Const: { Float: 1.25 } });
    expect(expr.str("hello")).toEqual({ Const: { Str: "hello" } });
    expect(expr.store("author_id")).toEqual({ StoreField: "author_id" });
    expect(expr.eq(expr.meta("x"), 1)).toEqual({ Eq: [{ Meta: "x" }, { Const: { Int: 1 } }] });
    expect(expr.gt(expr.meta("x"), 0)).toEqual({ Gt: [{ Meta: "x" }, { Const: { Int: 0 } }] });
    expect(expr.lt(expr.meta("x"), 10)).toEqual({ Lt: [{ Meta: "x" }, { Const: { Int: 10 } }] });
    expect(expr.and()).toEqual({ Const: { Bool: true } });
    expect(expr.and(expr.bool(true), expr.bool(false))).toEqual({
      And: [{ Const: { Bool: true } }, { Const: { Bool: false } }],
    });
    expect(expr.or()).toEqual({ Const: { Bool: false } });
    expect(expr.or(expr.bool(true), expr.bool(false))).toEqual({
      Or: [{ Const: { Bool: true } }, { Const: { Bool: false } }],
    });
    expect(expr.not(expr.bool(true))).toEqual({ Not: { Const: { Bool: true } } });
    expect(expr.add(expr.int(1), 2)).toEqual({ Add: [{ Const: { Int: 1 } }, { Const: { Int: 2 } }] });
    expect(expr.sub(expr.int(5), 3)).toEqual({ Sub: [{ Const: { Int: 5 } }, { Const: { Int: 3 } }] });
    expect(expr.concat("v", 1, expr.meta("tag"))).toEqual({
      Concat: [{ Const: { Str: "v" } }, { Const: { Int: 1 } }, { Meta: "tag" }],
    });
  });

  test("covers ui helpers, h() tag branches, color/edge parsing, and tree utilities in sdk/ui.ts", () => {
    resetHandlerIds(2 << 20);
    expect(parseColor("#f0a")).toEqual({ Rgba: [255, 0, 170, 255] });
    expect(parseColor("#11223344")).toEqual({ Rgba: [17, 34, 51, 68] });
    expect(parseColor("rgb(1, 2, 3)")).toEqual({ Rgba: [1, 2, 3, 255] });
    expect(parseColor({ Rgba: [4, 5, 6, 7] })).toEqual({ Rgba: [4, 5, 6, 7] });

    expect(normalizeEdges(8)).toEqual({ top: 8, right: 8, bottom: 8, left: 8 });
    expect(normalizeEdges([4, 12])).toEqual({ top: 4, right: 12, bottom: 4, left: 12 });
    expect(normalizeEdges({ top: 1, right: 2, bottom: 3, left: 4 })).toEqual({
      top: 1,
      right: 2,
      bottom: 3,
      left: 4,
    });

    const Custom = (props: { label?: string }) => ui.text(props.label ?? "");
    const tree = h(
      "div",
      null,
      h(Custom, { label: "custom" }),
      h("col", null, h("scrollView", null, "inline", 123)),
      h("spacer", null),
      h("hr", null),
      h("span", null, ["a", "b"]),
      h("icon", { name: "Star" }),
      h("img", { url: "https://example.com/a.png", width: 16, height: 16 }),
      h("button", { label: "Click" }),
      h("switch", { checked: true }),
      h("checkbox", { checked: true, label: "Chk" }),
      h("radio", { selected: true, value: "r1" }),
      h("progress", { value: 0.5, label: "Half" }),
      h("spinner", { size: 12 }),
      h("tabs", { tabs: [{ id: "t1", label: "T1", badge: 1 }], activeId: "t1" }),
      h("markdown", null, "# H1"),
      h("input", { value: "v", placeholder: "p", password: true }),
      h("select", { selected: "a", options: [["a", "A"]] }),
      h("slider", { value: 5, min: 0, max: 10, step: 1 }),
      h("badge", null, "B"),
      h("tooltip", { text: "Tip" }, ui.text("inner")),
      h("code", { language: "ts" }, "const x = 1;"),
      h("unknown-tag", null),
      ui.box({}, ui.scrollView({}, ui.spacer(), ui.toggle(true))),
      ui.input("val", "ph", { password: true }),
      ui.select("x", [["x", "X"]]),
      ui.slider(50, 0, 100, 5),
      ui.tooltip("Hover", {}, ui.text("target")),
      ui.codeBlock("ts", "export {};"),
      ui.fragment(ui.text("f1"), ui.text("f2")),
    );

    const flat = flattenTree(tree);
    expect(flat.root).toBe(1);
    expect(flat.nodes.length).toBeGreaterThan(20);
    expect(replaceTreeOp(flat)).toEqual({ ReplaceTree: { root: flat.root, nodes: flat.nodes } });
    expect(flattenTree(null)).toEqual({ root: null, nodes: [], handlers: new Map() });
  });

  test("addContextMenuItem rolls back handler on throw, guards post-stop clicks/filters, handles bad JSON, and avoids stale disposer clobbers", () => {
    const host = createMockHost("ctx-menu-hardening");
    const ctx = createSunriseClient("ctx-menu-hardening");
    const other = createSunriseClient("ctx-menu-hardening");

    const clicks: string[] = [];
    let filterCalls = 0;
    const stopFirst = ctx.gui.addContextMenuItem({
      id: "shared-item",
      label: "First",
      show: (target) => {
        filterCalls += 1;
        return Boolean(target.messageId);
      },
      onClick: (target) => clicks.push(`first:${target.messageId}`),
    });
    const firstItem = host.contextMenu.state.items.find((it) => it.item_id === "shared-item")!;
    expect(firstItem).toBeDefined();

    // Malformed JSON in filter returns false without throwing or calling show()
    const callsBeforeBadJson = filterCalls;
    expect(firstItem.filter?.("{bad json")).toBe(false);
    expect(filterCalls).toBe(callsBeforeBadJson);

    // Failed re-registration releases newly bound handler without dropping the existing active item
    const origAdd = host.raw.gui!.addContextMenuItem;
    host.raw.gui!.addContextMenuItem = () => {
      throw new Error("addContextMenuItem failed");
    };
    const beforeThrowId = allocateHandlerId();
    expect(() =>
      ctx.gui.addContextMenuItem({
        id: "shared-item",
        label: "Broken",
        onClick: () => clicks.push("broken"),
      }),
    ).toThrow("addContextMenuItem failed");
    host.raw.gui!.addContextMenuItem = origAdd;

    // Drain 2200 handler allocations so any released handler is evicted while active item stays clickable
    const drainStart = allocateHandlerId();
    for (let i = 0; i < 2200; i++) {
      ctx.gui.append("place", ui.row({ onClick: () => {} }, ui.text("x")), "drain");
    }
    const leakedFromThrow = [...host.state.uiHandlers.keys()].filter((id) => id > beforeThrowId && id < drainStart);
    expect(leakedFromThrow).toEqual([]);
    expect(host.state.uiHandlers.has(firstItem.handler_id)).toBe(true);

    // Re-registering with the same id supersedes the first disposer
    const stopSecond = other.gui.addContextMenuItem({
      id: "shared-item",
      label: "Second",
      onClick: (target) => clicks.push(`second:${target.messageId}`),
    });
    const secondItem = host.contextMenu.state.items.find((it) => it.item_id === "shared-item")!;
    expect(secondItem.label).toBe("Second");

    // Calling the stale first disposer must not remove the second item or throw on repeat calls
    stopFirst();
    stopFirst();
    expect(host.contextMenu.state.items).toHaveLength(1);
    expect(host.contextMenu.state.items[0]?.label).toBe("Second");

    // Queued post-stop MenuClick and filter calls on the stopped first item are ignored
    const callsBeforeStoppedFilter = filterCalls;
    expect(firstItem.filter?.(JSON.stringify(menuTarget("message", { messageId: "42" })))).toBe(false);
    expect(filterCalls).toBe(callsBeforeStoppedFilter);
    host.fireUiEvent(firstItem.handler_id, { MenuClick: menuTarget("message", { messageId: "42" }) });
    expect(clicks).toEqual([]);

    // Active second item still works
    host.fireUiEvent(secondItem.handler_id, { MenuClick: menuTarget("message", { messageId: "99" }) });
    expect(clicks).toEqual(["second:99"]);

    // Disposing after setSunriseHost(null) must not throw and stops future clicks
    setSunriseHost(null);
    expect(() => stopSecond()).not.toThrow();
    expect(host.contextMenu.state.items).toHaveLength(0);
    host.fireUiEvent(secondItem.handler_id, { MenuClick: menuTarget("message", { messageId: "100" }) });
    expect(clicks).toEqual(["second:99"]);

    host.cleanup();
  });

  test("showMenuTranslate and addMessageMenuItem guard repeat stops, post-stop mutations, bad JSON, and post-teardown disposal", () => {
    const host = createMockHost("decorate-hardening");
    const ctx = createSunriseClient("decorate-hardening");

    let hideCalls = 0;
    const origHide = host.raw.gui!.hideMenuTranslate!;
    host.raw.gui!.hideMenuTranslate = (id) => {
      hideCalls += 1;
      origHide(id);
    };

    const stopTranslate = ctx.gui.showMenuTranslate(() => {})!;
    expect(host.decorate.isMenuTranslateShown).toBe(true);
    setSunriseHost(null);
    expect(() => stopTranslate()).not.toThrow();
    expect(() => stopTranslate()).not.toThrow();
    expect(hideCalls).toBe(1);
    expect(host.decorate.isMenuTranslateShown).toBe(false);

    // Re-attach host to test addMessageMenuItem
    setSunriseHost(host.raw);
    const clicked: string[] = [];
    const item = ctx.gui.addMessageMenuItem({
      label: "Inspect",
      onClick: (id) => clicked.push(id),
    })!;
    item.show("555");
    const rawItem = host.contextMenu.state.items[0]!;
    expect(rawItem.filter?.(JSON.stringify(menuTarget("message", { messageId: "555" })))).toBe(true);
    expect(rawItem.filter?.("{invalid")).toBe(false);
    expect(rawItem.filter?.(JSON.stringify(menuTarget("message", { messageId: null })))).toBe(false);

    // Stop clears shown, ignores post-stop show/hide/click/filter, is idempotent, and works after setSunriseHost(null)
    setSunriseHost(null);
    expect(() => item.stop()).not.toThrow();
    expect(() => item.stop()).not.toThrow();
    item.show("555");
    item.hide("555");
    item.hide();
    expect(rawItem.filter?.(JSON.stringify(menuTarget("message", { messageId: "555" })))).toBe(false);
    host.fireUiEvent(rawItem.handler_id, { MenuClick: menuTarget("message", { messageId: "555" }) });
    expect(clicked).toEqual([]);

    host.cleanup();
  });

  test("gui.openModal releases newly bound handlers on throw without affecting an existing modal", () => {
    const host = createMockHost("modal-hardening");
    const ctx = createSunriseClient("modal-hardening");

    let existingClicks = 0;
    const closeExisting = ctx.gui.openModal({
      id: "m1",
      title: "Existing",
      body: ui.button({ label: "Body", onClick: () => { existingClicks += 1; } }),
      footer: ui.button({ label: "Footer", onClick: () => { existingClicks += 1; } }),
      onClose: () => { existingClicks += 1; },
    });
    const existingSpec = host.state.modals.get("m1")!;
    const existingBodyId = existingSpec.body_nodes.find((n: any) => n.on_click !== null).on_click as number;
    const existingFooterId = existingSpec.footer_nodes.find((n: any) => n.on_click !== null).on_click as number;
    const existingCloseId = existingSpec.on_close as number;

    const origOpenModal = host.raw.gui!.openModal!;
    host.raw.gui!.openModal = () => {
      throw new Error("openModal failed");
    };
    const beforeThrowId = allocateHandlerId();
    expect(() =>
      ctx.gui.openModal({
        id: "m1",
        title: "Broken",
        body: ui.button({ label: "B", onClick: () => {} }),
        footer: ui.button({ label: "F", onClick: () => {} }),
        onClose: () => {},
      }),
    ).toThrow("openModal failed");
    host.raw.gui!.openModal = origOpenModal;

    const drainStart = allocateHandlerId();
    for (let i = 0; i < 2200; i++) {
      ctx.gui.append("place", ui.row({ onClick: () => {} }, ui.text("x")), "drain");
    }
    const leaked = [...host.state.uiHandlers.keys()].filter((id) => id > beforeThrowId && id < drainStart);
    expect(leaked).toEqual([]);

    // Existing modal handlers remain intact and clickable
    host.fireUiEvent(existingBodyId, "Click");
    host.fireUiEvent(existingFooterId, "Click");
    host.fireUiEvent(existingCloseId, "Click");
    expect(existingClicks).toBe(3);

    closeExisting();
    host.cleanup();
  });

  test("chat.deleteOnClick prevents stale disposer clobbers, is idempotent, and disposes safely after host teardown", () => {
    const host = createMockHost("delete-on-click-hardening");
    const ctx = createSunriseClient("delete-on-click-hardening");
    const other = createSunriseClient("delete-on-click-hardening");

    let clearCalls = 0;
    const origDeleteOnClick = host.raw.chat.deleteOnClick;
    host.raw.chat.deleteOnClick = (key) => {
      if (key === null) clearCalls += 1;
      origDeleteOnClick(key);
    };

    const stopFirst = ctx.chat.deleteOnClick("backspace");
    expect(host.state.deleteKey).toBe("backspace");

    const stopSecond = other.chat.deleteOnClick("delete");
    expect(host.state.deleteKey).toBe("delete");

    // Stale disposer must not clobber the active key
    stopFirst();
    expect(host.state.deleteKey).toBe("delete");
    expect(clearCalls).toBe(0);

    // Active disposer works even after setSunriseHost(null) and is idempotent
    setSunriseHost(null);
    expect(() => stopSecond()).not.toThrow();
    expect(host.state.deleteKey).toBeNull();
    expect(clearCalls).toBe(1);

    expect(() => stopSecond()).not.toThrow();
    expect(clearCalls).toBe(1);

    host.cleanup();
  });
});
