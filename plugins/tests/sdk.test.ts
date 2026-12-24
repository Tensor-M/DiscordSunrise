import { describe, expect, test } from "bun:test";
import {
  DISCORD_EPOCH,
  Fragment,
  OptionType,
  bindLocal,
  bindSetting,
  definePlugin,
  definePluginSettings,
  expr,
  flattenTree,
  h,
  parseColor,
  snowflakeDeltaMs,
  snowflakeTimestampMs,
  ui,
} from "@sunrise/sdk";
import { jsx } from "@sunrise/sdk/jsx-runtime";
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

  test("handles exceptions thrown in start() and stop() cleanup callbacks", () => {
    const host = createMockHost("throw-plugin");
    let stopHookCalls = 0;
    const throwingStart = definePlugin({
      id: "throw-start",
      name: "ThrowStart",
      description: "Throws inside start()",
      managedStyle: ".throw-start { display: block; }",
      start() {
        throw new Error("boom in start");
      },
      stop() {
        stopHookCalls += 1;
      },
    });
    expect(() => throwingStart.start()).toThrow("boom in start");
    expect(host.state.styles.has("throw-start.managed")).toBe(false);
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
    expect(() => throwingCleanup.stop()).not.toThrow();
    expect(cleanupCalls).toBe(1);
    expect(host.state.styles.has("throw-cleanup.managed")).toBe(false);
    expect(stopAfterCleanupCalls).toBe(1);
    // cleanup was cleared before execution, so a subsequent stop() does not re-run cleanup.
    expect(() => throwingCleanup.stop()).not.toThrow();
    expect(cleanupCalls).toBe(1);
    expect(host.state.styles.has("throw-cleanup.managed")).toBe(false);
    expect(stopAfterCleanupCalls).toBe(2);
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

  test("plugin.stop() automatically disposes all tracked resources without a manual cleanup function", () => {
    const host = createMockHost("auto-dispose");
    let restReqCalls = 0;
    let restRespCalls = 0;
    let timerTicks = 0;
    let manualDecorator: { stop(): void } | null = null;
    let manualStyleOff: (() => void) | null = null;

    const plugin = definePlugin({
      name: "AutoDispose",
      id: "auto-dispose",
      description: "Allocates resources across all client APIs without returning cleanup",
      managedStyle: ".managed { color: red; }",
      start(ctx) {
        ctx.gateway.on("MESSAGE_CREATE", () => {});
        ctx.rest.onRequest((req) => {
          restReqCalls += 1;
          return req;
        });
        ctx.rest.onResponse((_req, resp) => {
          restRespCalls += 1;
          return resp;
        });
        ctx.net.setEndpointRule({ id: "r1", method: "POST", pathPattern: "/typing", action: "drop" });
        ctx.store.onPresences(() => {});
        ctx.slots.mount("message.time", "1001", ui.badge("A"));
        ctx.slots.mountTemplate("username.badges", { badgeText: expr.str("B") });
        manualStyleOff = ctx.styles.add("custom-style", ".x { display: none; }");
        ctx.commands.register({ name: "alpha", description: "Alpha", options: [] }, () => "ok");
        ctx.keybinds.register({ action_id: "kb1", label: "KB1", shortcut: "ctrl-shift-1" }, () => {});

        ctx.gui.mountTitleBarButton({ id: "tb1", icon: 1, tooltip: "TB" });
        manualDecorator = ctx.gui.decorate("user-", () => ui.badge("D"));
        ctx.gui.replaceStatusDots(() => ui.badge("S"));
        ctx.gui.prepend("#a", ui.badge("1"), "g-prepend");
        ctx.gui.append("#b", ui.badge("2"), "g-append");
        ctx.gui.replaceChildren("#c", ui.badge("3"), "g-replace");
        ctx.gui.removeChildren("#d", "g-clear");
        ctx.gui.hide("#e", "g-hide");
        ctx.gui.patchStyle("#f", { opacity: 0.5 }, "g-style");
        ctx.gui.addChatbarButton({ id: "cb1", tooltip: "CB1" });
        ctx.gui.mountChatbarButton({ id: "cb2", icon: 2, tooltip: "CB2" });
        ctx.gui.openModal({ id: "m1", title: "Modal", body: ui.text("Body") });

        ctx.account.onShowActivityChange(() => {});
        ctx.media.onChange("spotify", () => {});
        ctx.messages.onSend(() => {});
        ctx.messages.onLoaded(() => {});
        ctx.timers.every(250, () => { timerTicks += 1; });
        ctx.timers.after(500, () => { timerTicks += 1; });
        ctx.voice.raiseLimit({ max: 300 });
      },
    });

    plugin.start();

    expect(host.state.gatewayHandlers.length).toBe(1);
    expect(host.state.endpointRules.size).toBe(1);
    expect(host.presences.watchers).toBe(1);
    expect(host.state.mountedTargets.size).toBe(1);
    expect(host.state.styles.size).toBe(2);
    expect(host.state.commands.size).toBe(1);
    expect(host.state.keybinds.length).toBe(1);
    expect(host.titleBar.buttons.size).toBe(1);
    expect(host.decorate.prefixes.length).toBe(2);
    expect(host.state.guiRules.size).toBe(6);
    expect(host.state.chatbarButtons.size).toBe(2);
    expect(host.state.modals.size).toBe(1);
    expect(host.account.listeners.size).toBe(1);
    expect(host.media.watching).toBe(1);
    expect(host.outgoing.listening).toBe(1);
    expect(host.loaded.listening).toBe(1);
    expect(host.timers.running).toBe(2);
    expect(host.voice.limit?.max).toBe(300);

    // Manually disposing a style and decorator twice should be idempotent.
    manualStyleOff!();
    manualStyleOff!();
    manualDecorator!.stop();
    manualDecorator!.stop();
    expect(host.state.styles.has("custom-style")).toBe(false);
    expect(host.decorate.prefixes.length).toBe(1);

    plugin.stop();

    expect(host.state.gatewayHandlers.length).toBe(0);
    expect(host.state.endpointRules.size).toBe(0);
    expect(host.presences.watchers).toBe(0);
    expect(host.state.mountedTargets.size).toBe(0);
    expect(host.state.mountedSlots.size).toBe(0);
    expect(host.state.styles.size).toBe(0);
    expect(host.state.commands.size).toBe(0);
    expect(host.state.keybinds.length).toBe(0);
    expect(host.titleBar.buttons.size).toBe(0);
    expect(host.decorate.prefixes.length).toBe(0);
    expect(host.state.guiRules.size).toBe(0);
    expect(host.state.chatbarButtons.size).toBe(0);
    expect(host.state.modals.size).toBe(0);
    expect(host.account.listeners.size).toBe(0);
    expect(host.media.watching).toBe(0);
    expect(host.outgoing.listening).toBe(0);
    expect(host.loaded.listening).toBe(0);
    expect(host.timers.running).toBe(0);
    expect(host.voice.limit).toBeNull();

    // REST interceptors and timers should no longer fire after stop.
    host.emitRestRequest({ method: "GET", path: "/test", headers: {}, body: null });
    host.emitRestResponse(
      { method: "GET", path: "/test", headers: {}, body: null },
      { status: 200, headers: {}, body: "{}" },
    );
    host.timers.advance(2000);
    expect(restReqCalls).toBe(0);
    expect(restRespCalls).toBe(0);
    expect(timerTicks).toBe(0);

    host.cleanup();
  });

  test("calling plugin.start() twice in a row disposes the first run before starting the second", () => {
    const host = createMockHost("double-start");
    let run = 0;
    const events: string[] = [];

    const plugin = definePlugin({
      name: "DoubleStart",
      id: "double-start",
      description: "Starts twice without an explicit stop",
      start(ctx) {
        const current = ++run;
        events.push(`start:${current}`);
        ctx.styles.add(`style-${current}`, `.s${current} {}`);
        ctx.gateway.on("MESSAGE_CREATE", () => {
          events.push(`gw:${current}`);
        });
        return () => {
          events.push(`cleanup:${current}`);
        };
      },
      stop() {
        events.push("stop");
      },
    });

    plugin.start();
    expect(host.state.styles.has("style-1")).toBe(true);
    expect(host.state.gatewayHandlers.length).toBe(1);

    plugin.start();
    expect(host.state.styles.has("style-1")).toBe(false);
    expect(host.state.styles.has("style-2")).toBe(true);
    expect(host.state.gatewayHandlers.length).toBe(1);

    host.emitGateway("MESSAGE_CREATE", {});
    expect(events).toEqual(["start:1", "cleanup:1", "stop", "start:2", "gw:2"]);

    plugin.stop();
    expect(host.state.styles.size).toBe(0);
    expect(host.state.gatewayHandlers.length).toBe(0);
    host.cleanup();
  });

  test("throwing inside def.start rolls back managedStyle and prior resources, clears activeCtx, and rethrows", () => {
    const host = createMockHost("start-throw");
    const seenClients: unknown[] = [];
    let shouldFail = true;

    const plugin = definePlugin({
      name: "StartThrow",
      id: "start-throw",
      description: "Fails midway through startup",
      managedStyle: ".throw { opacity: 1; }",
      start(ctx) {
        seenClients.push(ctx);
        ctx.styles.add("partial-style", ".partial {}");
        ctx.gui.hide("#partial-rule", "partial-rule");
        ctx.timers.every(250, () => {});
        if (shouldFail) {
          throw new Error("boom during start");
        }
      },
      onSettingChange(_key, _value, ctx) {
        seenClients.push(ctx);
      },
    });

    expect(() => plugin.start()).toThrow("boom during start");
    expect(host.state.styles.size).toBe(0);
    expect(host.state.guiRules.size).toBe(0);
    expect(host.timers.running).toBe(0);

    // activeCtx was cleared on rollback, so subsequent handler receives a fresh client.
    plugin.onSettingChange?.("k", "v");
    expect(seenClients.length).toBe(2);
    expect(seenClients[1]).not.toBe(seenClients[0]);

    // Starting again after failure succeeds cleanly.
    shouldFail = false;
    plugin.start();
    expect(host.state.styles.has("start-throw.managed")).toBe(true);
    expect(host.state.styles.has("partial-style")).toBe(true);
    plugin.stop();
    expect(host.state.styles.size).toBe(0);
    host.cleanup();
  });

  test("throwing inside cleanup does not prevent client disposal, managedStyle removal, def.stop, or clearing activeCtx", () => {
    const host = createMockHost("cleanup-throw");
    let defStopCalled = 0;
    const seenClients: unknown[] = [];

    const plugin = definePlugin({
      name: "CleanupThrow",
      id: "cleanup-throw",
      description: "Throws during cleanup",
      managedStyle: ".cleanup-throw { color: blue; }",
      start(ctx) {
        seenClients.push(ctx);
        ctx.styles.add("extra-style", ".extra {}");
        ctx.gui.mountChatbarButton({ id: "cleanup-btn", icon: 1, tooltip: "Btn" });
        ctx.timers.every(250, () => {});
        return () => {
          // Verify cleanup runs before automatic resource disposal.
          expect(host.state.styles.has("extra-style")).toBe(true);
          throw new Error("cleanup exploded");
        };
      },
      stop() {
        defStopCalled += 1;
      },
      onSettingChange(_key, _value, ctx) {
        seenClients.push(ctx);
      },
    });

    plugin.start();
    expect(() => plugin.stop()).not.toThrow();

    expect(host.state.styles.size).toBe(0);
    expect(host.state.chatbarButtons.size).toBe(0);
    expect(host.timers.running).toBe(0);
    expect(defStopCalled).toBe(1);
    expect(host.state.logs.some((l) => l.level === "error" && l.message.includes("cleanup exploded"))).toBe(true);

    // activeCtx was cleared, so next access creates a new client instance.
    plugin.onSettingChange?.("k", "v");
    expect(seenClients.length).toBe(2);
    expect(seenClients[1]).not.toBe(seenClients[0]);
    host.cleanup();
  });

  test("starting after stop() allocates a fresh client with reset closure state", () => {
    const host = createMockHost("fresh-client");
    const clients: unknown[] = [];
    let staleVoiceRestore: (() => void) | null = null;
    let run = 0;

    const plugin = definePlugin({
      name: "FreshClient",
      id: "fresh-client",
      description: "Verifies fresh client closures across stop/start cycles",
      start(ctx) {
        clients.push(ctx);
        run += 1;
        if (run === 1) {
          ctx.gui.mountChatbarButton({ id: "cb", icon: 10, tooltip: "Run 1" });
          ctx.gui.mountTitleBarButton({ id: "tb", icon: 20, tooltip: "Run 1" });
          ctx.keybinds.register({ action_id: "kb", label: "KB", shortcut: "ctrl-shift-2" }, () => {});
          staleVoiceRestore = ctx.voice.raiseLimit({ max: 250 });
        } else {
          // On run 2, mountedButtons and titleBar mounted maps should be empty.
          ctx.gui.updateTitleBarButton({ id: "tb", tooltip: "ShouldNotMount" });
          expect(host.titleBar.buttons.has("tb")).toBe(false);
          ctx.gui.updateChatbarButton({ id: "cb", tooltip: "Fresh" });
          expect(host.state.chatbarButtons.get("cb")?.icon_id).toBe(0);
          // Keybinds map should be empty, so registering a new keybind does not revive run 1's keybind.
          const offKb2 = ctx.keybinds.register({ action_id: "kb2", label: "KB2", shortcut: "ctrl-shift-3" }, () => {});
          offKb2();
          expect(host.state.keybinds.length).toBe(0);
          // Voice raiseLimit on the fresh client starts with a fresh counter.
          const restoreRun2 = ctx.voice.raiseLimit({ max: 350 });
          staleVoiceRestore?.();
          expect(host.voice.limit?.max).toBe(350);
          restoreRun2();
          expect(host.voice.limit).toBeNull();
        }
      },
    });

    plugin.start();
    plugin.stop();
    plugin.start();

    expect(clients.length).toBe(2);
    expect(clients[1]).not.toBe(clients[0]);

    plugin.stop();
    host.cleanup();
  });

  test("disposing one slash command leaves sibling commands registered and functional", () => {
    const host = createMockHost("commands-plugin");
    let offFirst: (() => void) | null = null;

    const plugin = definePlugin({
      name: "CommandsPlugin",
      id: "commands-plugin",
      description: "Registers two commands and disposes only the first",
      start(ctx) {
        offFirst = ctx.commands.register(
          { name: "first", description: "First command", options: [] },
          () => "from-first",
        );
        ctx.commands.register(
          { name: "second", description: "Second command", options: [] },
          () => "from-second",
        );
      },
    });

    plugin.start();
    expect(host.runCommand("first").reply_text).toBe("from-first");
    expect(host.runCommand("second").reply_text).toBe("from-second");

    offFirst!();
    // Idempotent second call should not affect remaining command.
    offFirst!();
    expect(host.state.commands.has("first")).toBe(false);
    expect(host.state.commands.has("second")).toBe(true);
    expect(host.runCommand("second").reply_text).toBe("from-second");

    plugin.stop();
    expect(host.state.commands.size).toBe(0);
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
});
