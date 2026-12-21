import { describe, expect, test } from "bun:test";
import {
  DISCORD_EPOCH,
  Fragment,
  OptionType,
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
    expect(host.state.notices[0]?.message).toBe("hi");
    plugin.onSettingChange?.("label", "bye");
    expect(settings.store.label).toBe("bye");
    plugin.stop();
    expect(host.state.styles.has("sample-plugin.managed")).toBe(false);
    host.cleanup();
  });

  test("exposes universal programmatic GUI mutations, chatbar buttons, SVG assets, and SilentTyping sync", () => {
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
    ui.gui.setSilentTyping(true);

    expect(host.state.guiRules.size).toBe(3);
    expect(host.state.svgAssets.has("icons/custom-test.svg")).toBe(true);
    expect(host.state.chatbarButtons.has("btn-test")).toBe(true);
    expect(host.state.silentTypingEnabled).toBe(true);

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

    const tabAdv = spec.body_nodes.find(
      (n: any) => typeof n.widget_type === "object" && "Button" in n.widget_type && n.widget_type.Button.label === "Advanced",
    );
    host.fireUiEvent(tabAdv.on_click, "Click");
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
});
