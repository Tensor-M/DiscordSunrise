import { describe, expect, test } from "bun:test";
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";
import { pathToFileURL } from "node:url";
import { TESTED_IDS } from "../catalog-metadata.ts";

const rootDir = join(import.meta.dir, "..");
const repoDir = join(rootDir, "..");
const themesDir = join(rootDir, "themes");
const distDir = join(rootDir, "dist");
const publishedDir = join(repoDir, "marketplace");
const marketplaceDir = join(repoDir, "marketplace-all");

async function importExternalizedBundle<T = { default: { id: string } }>(filePath: string): Promise<T> {
  const sdkUrl = pathToFileURL(join(distDir, "sdk.js")).href;
  const jsxUrl = pathToFileURL(join(rootDir, "sdk/jsx-runtime.ts")).href;
  const code = readFileSync(filePath, "utf8")
    .replaceAll(/from\s*["']@sunrise\/sdk["']/g, `from ${JSON.stringify(sdkUrl)}`)
    .replaceAll(/from\s*["']@sunrise\/sdk\/jsx-runtime["']/g, `from ${JSON.stringify(jsxUrl)}`);
  const dir = mkdtempSync(join(tmpdir(), "sunrise-bundle-"));
  const tempPath = join(dir, `${basename(filePath, ".js")}.mjs`);
  try {
    writeFileSync(tempPath, code, "utf8");
    return await import(pathToFileURL(tempPath).href);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

describe("themes and dist bundle", () => {
  test("ships themes with a name, colors and nothing that does not work", () => {
    const files = readdirSync(themesDir).sort();
    expect(files).toEqual(["midnight.sunrise.css", "minimal.sunrise.css", "slate.sunrise.css"]);
    for (const file of files) {
      const css = readFileSync(join(themesDir, file), "utf8");
      expect(css).toContain("@name ");
      expect(css).toContain("@description ");
      expect(css).toContain("--background-primary:");
      expect(css).not.toMatch(/view\(|leyline\(|@wallpaper|@keyframes|url\(|transition|--font-/);
    }
  });

  test("publishes only tested and community plugins", () => {
    const read = (dir: string) => JSON.parse(readFileSync(join(dir, "index.json"), "utf8")).plugins;
    const published = read(publishedDir) as { id: string; source_path: string; bundle_path_or_url: string }[];
    const builtins = published.filter((p) => p.source_path.startsWith("plugins/builtin/"));
    expect(builtins.map((p) => p.id).sort()).toEqual([...TESTED_IDS].sort());
    expect(readdirSync(join(publishedDir, "packages")).sort()).toEqual(published.map((p) => p.id).sort());
    for (const plugin of published) {
      expect(read(marketplaceDir)).toContainEqual(plugin);
      expect(existsSync(join(publishedDir, plugin.bundle_path_or_url))).toBe(true);
    }
  });

  test("bundles only silent-typing in dist and puts every plugin in marketplace-all/", async () => {
    const manifestPath = join(distDir, "manifest.json");
    expect(existsSync(manifestPath)).toBe(true);
    const manifest = JSON.parse(readFileSync(manifestPath, "utf8")) as { id: string; entry: string }[];
    expect(manifest.map((m) => m.id)).toEqual(["silent-typing"]);

    const distFiles = readdirSync(distDir).sort();
    expect(distFiles).toEqual(["manifest.json", "sdk.js", "silent-typing.js", "vencord-compat.js"]);

    for (const entry of manifest) {
      const entryPath = join(distDir, entry.entry);
      const code = readFileSync(entryPath, "utf8");
      expect(code.length).toBeGreaterThan(200);
      expect(code).toMatch(/from\s*["']@sunrise\/sdk["']/);
      expect(code).not.toContain("__sunrise_host");
      expect((await importExternalizedBundle(entryPath)).default.id).toBe(entry.id);
    }

    const compatPath = join(distDir, "vencord-compat.js");
    const compatCode = readFileSync(compatPath, "utf8");
    expect(compatCode.length).toBeGreaterThan(200);
    expect(compatCode).toMatch(/from\s*["']@sunrise\/sdk["']/);
    expect(compatCode).not.toContain("__sunrise_host");
    const compatModule = await importExternalizedBundle<Record<string, unknown>>(compatPath);
    const compatSource = await import("../vencord-compat/index.ts");
    expect(Object.keys(compatModule).sort()).toEqual(Object.keys(compatSource).sort());
    expect(typeof compatModule.definePlugin).toBe("function");

    const cargoToml = readFileSync(join(repoDir, "Cargo.toml"), "utf8");
    const runtimeVersion = cargoToml.match(/^version = "(.+)"/m)?.[1];
    expect(runtimeVersion).toBeTruthy();

    const indexPath = join(marketplaceDir, "index.json");
    expect(existsSync(indexPath)).toBe(true);
    const index = JSON.parse(readFileSync(indexPath, "utf8")) as {
      schema_version: number;
      plugins: {
        id: string;
        category: string;
        bundle_path_or_url: string;
        sha256: string;
        source_path: string;
        authors: Record<string, unknown>[];
        discord_server: string | null;
        readme_markdown: string;
        min_sunrise_version: string;
        website?: unknown;
        source_url?: unknown;
      }[];
    };
    expect(index.schema_version).toBe(1);
    const builtins = index.plugins.filter((p) => p.source_path.startsWith("plugins/builtin/"));
    expect(builtins.length).toBe(12);
    expect(index.plugins.some((p) => p.id === "silent-typing")).toBe(true);
    expect(index.plugins.some((p) => p.id === "no-track")).toBe(false);

    for (const plugin of index.plugins) {
      expect(["Privacy", "Utility", "Chat", "Appearance"]).toContain(plugin.category);
      expect(plugin.website).toBeUndefined();
      expect(plugin.source_url).toBeUndefined();
      for (const author of plugin.authors) {
        expect(author.url).toBeUndefined();
      }
      expect(existsSync(join(repoDir, plugin.source_path))).toBe(true);
      if (plugin.discord_server) {
        expect(/^https:\/\/discord\.gg\/[A-Za-z0-9-]+$/.test(plugin.discord_server)).toBe(true);
      }
      const bundlePath = join(marketplaceDir, plugin.bundle_path_or_url);
      expect(existsSync(bundlePath)).toBe(true);
      const bytes = readFileSync(bundlePath);
      const digest = new Bun.CryptoHasher("sha256").update(bytes).digest("hex");
      expect(digest).toBe(plugin.sha256);
      expect(Bun.semver.order(plugin.min_sunrise_version, runtimeVersion!)).not.toBe(1);
      const code = bytes.toString("utf8");
      expect(code).toMatch(/from\s*["']@sunrise\/sdk["']/);
      expect(code).not.toContain("__sunrise_host");
      expect((await importExternalizedBundle(bundlePath)).default.id).toBe(plugin.id);
    }
    const publishedIndex = JSON.parse(readFileSync(join(publishedDir, "index.json"), "utf8")) as {
      plugins: { id: string; min_sunrise_version: string }[];
    };
    for (const plugin of publishedIndex.plugins) {
      expect(Bun.semver.order(plugin.min_sunrise_version, runtimeVersion!)).not.toBe(1);
    }
    for (const { readme_markdown: readme } of builtins) {
      for (const part of ["# ", "## Features", "- ", "`", "> ", "```"]) {
        expect(readme).toContain(part);
      }
      expect(readme).not.toContain("http://");
      expect(readme).not.toContain("https://");
    }
    const distManifest = JSON.parse(readFileSync(manifestPath, "utf8")) as {
      readme_markdown: string;
      website?: unknown;
      source_url?: unknown;
    }[];
    expect(distManifest[0].readme_markdown).toContain("# SilentTyping");
    expect(distManifest[0].readme_markdown).toContain("## Features");
    expect(distManifest[0].website).toBeUndefined();
    expect(distManifest[0].source_url).toBeUndefined();
  });
});
