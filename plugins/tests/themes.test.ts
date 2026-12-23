import { describe, expect, test } from "bun:test";
import { existsSync, readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { TESTED_IDS } from "../catalog-metadata.ts";

const rootDir = join(import.meta.dir, "..");
const repoDir = join(rootDir, "..");
const themesDir = join(rootDir, "themes");
const distDir = join(rootDir, "dist");
const publishedDir = join(repoDir, "marketplace");
const marketplaceDir = join(repoDir, "marketplace-all");

describe("themes and dist bundle", () => {
  test("ships 3 valid SunriseSS themes exercising required selectors and tokens", () => {
    const files = [
      "compact-grid.sunrise.css",
      "frosted-midnight.sunrise.css",
      "right-rail-minimal.sunrise.css",
    ];
    for (const file of files) {
      const css = readFileSync(join(themesDir, file), "utf8");
      expect(css).toContain("@layer theme");
      expect(css).toContain("--bg-primary:");
      expect(css).toContain('[id^="message-');
      expect(css).toContain("view(");
      expect(css).toContain("leyline(");
      expect(css).not.toContain("/*");
      expect(css).not.toContain("//");
    }
    const frosted = readFileSync(join(themesDir, "frosted-midnight.sunrise.css"), "utf8");
    expect(frosted).toContain("@wallpaper");
    expect(frosted).toContain("backdrop-filter: blur(");
    const rightRail = readFileSync(join(themesDir, "right-rail-minimal.sunrise.css"), "utf8");
    expect(rightRail).toContain("display: none;");
    expect(rightRail).toContain("order: 2;");
  });

  test("ships 2 legacy BetterDiscord/Vencord .theme.css fixtures with metadata headers", () => {
    for (const file of ["legacy-midnight.theme.css", "legacy-wallpaper.theme.css"]) {
      const css = readFileSync(join(themesDir, file), "utf8");
      expect(css).toContain("@name");
      expect(css).toContain("@author");
      expect(css).toContain("@description");
      expect(css).toContain("--background-primary:");
    }
    const wp = readFileSync(join(themesDir, "legacy-wallpaper.theme.css"), "utf8");
    expect(wp).toContain("--app-bg:");
    expect(wp).toContain("--backdrop-blur:");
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
      const code = readFileSync(join(distDir, entry.entry), "utf8");
      expect(code.length).toBeGreaterThan(200);
      expect(code).not.toContain('from "@sunrise/');
      expect((await import(join(distDir, entry.entry))).default.id).toBe(entry.id);
    }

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
        website?: unknown;
        source_url?: unknown;
      }[];
    };
    expect(index.schema_version).toBe(1);
    const builtins = index.plugins.filter((p) => p.source_path.startsWith("plugins/builtin/"));
    expect(builtins.length).toBe(21);
    expect(index.plugins.some((p) => p.id === "silent-typing")).toBe(true);
    expect(index.plugins.some((p) => p.id === "no-track")).toBe(false);
    expect(index.plugins.some((p) => p.authors.length === 0)).toBe(true);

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
      const code = bytes.toString("utf8");
      expect(code).not.toContain('from "@sunrise/');
      expect((await import(bundlePath)).default.id).toBe(plugin.id);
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
