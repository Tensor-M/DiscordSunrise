import { describe, expect, test } from "bun:test";
import { flattenTree, ui } from "@sunrise/sdk";

describe("ui.clock and ui.timeBar", () => {
  test("a clock starts now and runs unless told otherwise", () => {
    const before = Date.now();
    const [node] = flattenTree(ui.clock({ from: 5_000 })).nodes;
    const { Clock: clock } = node.widget_type as { Clock: Record<string, unknown> };
    expect(clock).toMatchObject({ from_ms: 5_000, to_ms: null, rate: 1, running: true });
    expect(clock.at_ms).toBeGreaterThanOrEqual(before);
    expect(clock.at_ms).toBeLessThanOrEqual(Date.now());
  });

  test("numbers that JSON cannot hold do not get through", () => {
    const [node] = flattenTree(ui.clock({ from: NaN, to: Infinity, rate: NaN, at: 7 })).nodes;
    expect(node.widget_type).toEqual({
      Clock: { from_ms: 0, to_ms: null, at_ms: 7, rate: 1, running: true },
    });
  });

  test("a time bar is as long as its later end and only seeks if asked to", () => {
    const still = flattenTree(ui.timeBar({ from: 90_000, to: 0, at: 1 })).nodes[0];
    expect(still.widget_type).toMatchObject({ TimeBar: { length_ms: 90_000 } });
    expect(still.on_change).toBeNull();

    const seeks: number[] = [];
    const flat = flattenTree(
      ui.timeBar({ from: 1_000, length: 60_000, onSeek: (ms) => seeks.push(ms) }),
    );
    expect(flat.nodes[0].widget_type).toMatchObject({ TimeBar: { length_ms: 60_000 } });
    flat.handlers.get(flat.nodes[0].on_change!)?.({ Slider: 30_000 });
    expect(seeks).toEqual([30_000]);
  });
});
