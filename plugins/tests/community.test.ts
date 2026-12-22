import { afterEach, describe, expect, test } from "bun:test";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { findProblems, loadCommunityPlugins } from "../community.ts";
import { definePlugin, type SunriseClient, type SunrisePlugin } from "../sdk/index.ts";
import { createMockHost } from "./mock-host.ts";

describe("plugins in plugins/community", async () => {
  const plugins = await loadCommunityPlugins();
  test("are all valid", () => expect(plugins).toBeArray());
  for (const { plugin } of plugins) {
    test(`${plugin.id} starts and stops`, () => startAndStop(plugin));
  }
});

/** With no more than the plugin gets in Sunrise, which has no Intl. */
function startAndStop(plugin: SunrisePlugin<any>) {
  createMockHost(plugin.id, plugin.permissions);
  const intl = globalThis.Intl;
  Reflect.deleteProperty(globalThis, "Intl");
  try {
    plugin.start();
    plugin.stop();
  } finally {
    globalThis.Intl = intl;
  }
}

describe("starting a new plugin", () => {
  const starts = (permissions: string[], start: SunrisePlugin["start"]) => () =>
    startAndStop(definePlugin({ id: "hello", name: "Hello", permissions, start }));

  test("fails without the permissions it needs", () => {
    const addsStyle = (ctx: SunriseClient) => ctx.styles.add("hello", "div {}");
    expect(starts(["STYLESHEETS"], addsStyle)).not.toThrow();
    expect(starts([], addsStyle)).toThrow("styles.add needs STYLESHEETS");
    expect(starts([], (ctx) => void ctx.notices.info("Hello!"))).not.toThrow();
  });

  test("fails with what Sunrise does not have", () => {
    expect(starts([], () => void new Intl.NumberFormat("en"))).toThrow("Intl");
  });
});

describe("the check for new plugins", () => {
  const meta = { category: "Utility", authors: [{ name: "octocat" }] };
  const plugin = (changes = {}) =>
    definePlugin({ id: "hello", name: "Hello", description: "Says hello.", ...changes });
  const problems = (id: string, changes = {}, metaChanges = {}) =>
    findProblems(id, plugin({ id, ...changes }), { ...meta, ...metaChanges }, new Set(["taken"]));

  test("accepts a good plugin", () => {
    expect(problems("hello")).toEqual([]);
    expect(problems("hello", { permissions: ["COMMANDS"] })).toEqual([]);
    expect(problems("hello", {}, { discord_server: "https://discord.gg/abc" })).toEqual([]);
  });

  test("names what is wrong", () => {
    expect(findProblems("hello", undefined, meta, new Set())).toHaveLength(1);
    expect(problems("Hello")).toHaveLength(1);
    expect(problems("aux")).toHaveLength(1);
    expect(problems("code-highlight")).toHaveLength(1);
    expect(problems("taken")).toHaveLength(1);
    expect(problems("hello", { id: "other" })).toHaveLength(1);
    expect(problems("hello", { name: "Taken" })).toHaveLength(1);
    expect(problems("hello", { version: "1.0" })).toHaveLength(1);
    expect(problems("hello", { description: " " })).toHaveLength(1);
    expect(problems("hello", { description: "x".repeat(201) })).toHaveLength(1);
    expect(problems("hello", { permissions: ["EXTERNAL_FETCH"] })).toHaveLength(1);
    expect(problems("hello", {}, { category: "Games" })).toHaveLength(1);
    expect(problems("hello", {}, { authors: [] })).toHaveLength(1);
    expect(problems("hello", {}, { authors: ["octocat"] })).toHaveLength(1);
    expect(problems("hello", {}, { discord_server: "https://example.com" })).toHaveLength(1);
  });
});

describe("loading a folder of plugins", () => {
  let folder = "";
  const write = (id: string, files: Record<string, string>) => {
    folder ||= mkdtempSync(join(tmpdir(), "sunrise-community-"));
    mkdirSync(join(folder, id));
    for (const [name, text] of Object.entries(files)) writeFileSync(join(folder, id, name), text);
  };
  const files = {
    "index.ts":
      'export default { id: "hello", name: "Hello", version: "1.0.0", description: "Hi.", permissions: [], subscribedEvents: [] };',
    "plugin.json": '{ "category": "Chat", "authors": [{ "name": "octocat", "url": "x" }] }',
    "README.md": "# Hello\r\n",
  };
  afterEach(() => {
    rmSync(folder, { recursive: true, force: true });
    folder = "";
  });

  test("reads the code, the details and the README", async () => {
    write("hello", files);
    const [hello] = await loadCommunityPlugins(folder);
    expect(hello.plugin.name).toBe("Hello");
    expect(hello.entry).toBe("community/hello/index.ts");
    expect(hello.meta).toEqual({
      category: "Chat",
      authors: [{ name: "octocat" }],
      discord_server: null,
      readme_markdown: "# Hello\n",
    });
  });

  test("does not take a huge README", async () => {
    write("hello", { ...files, "README.md": "x".repeat(65 * 1024) });
    expect(loadCommunityPlugins(folder)).rejects.toThrow("README.md is larger than 64 KB");
  });

  test("says which file is missing", async () => {
    write("hello", { "index.ts": files["index.ts"], "plugin.json": files["plugin.json"] });
    expect(loadCommunityPlugins(folder)).rejects.toThrow("plugins/community/hello has no README.md");
  });
});
