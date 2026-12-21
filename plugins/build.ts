import { mkdir, readFile, rm, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { builtinPlugins } from "./builtin/index.ts";
import {
  CATALOG_METADATA,
  SILENT_TYPING_META,
  type MarketplaceAuthorMeta,
  type MarketplaceCategory,
} from "./catalog-metadata.ts";

interface MarketplaceEntry {
  id: string;
  name: string;
  version: string;
  author: string;
  authors: MarketplaceAuthorMeta[];
  description: string;
  readme_markdown: string;
  category: MarketplaceCategory;
  permissions: string[];
  subscribed_events: string[];
  sha256: string;
  signature_ed25519: string | null;
  owner_pubkey: string | null;
  discord_server: string | null;
  bundle_path_or_url: string;
  assets: { path: string; sha256: string; source: string }[];
  min_sunrise_version: string;
}

const DEFAULT_INSTALLED_IDS = new Set(["silent-typing"]);
const INTERNAL_CORE_IDS = new Set(["no-track"]);

function stripBundlerComments(source: string): string {
  const lines = source.split("\n").filter((line) => !/^\s*\/\//.test(line));
  return lines.join("\n").replace(/\n{3,}/g, "\n\n").trim() + "\n";
}

function normalizeDefaultExport(source: string): string {
  const exportBlockRe = /export\s*\{([\s\S]*?)\};?\s*$/;
  const match = source.match(exportBlockRe);
  if (!match) return source;
  const items = match[1]
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean);
  let defaultIdent: string | null = null;
  const named: string[] = [];
  for (const item of items) {
    const asDefault = item.match(/^([A-Za-z0-9_$]+)\s+as\s+default$/);
    if (asDefault) {
      defaultIdent = asDefault[1];
    } else {
      named.push(item);
    }
  }
  if (!defaultIdent) return source;
  const head = source.slice(0, match.index).trimEnd();
  const namedLine = named.length > 0 ? `\nexport { ${named.join(", ")} };` : "";
  return `${head}${namedLine}\nexport default ${defaultIdent};\n`;
}

async function cleanBundle(filePath: string, rewriteDefault: boolean): Promise<Uint8Array> {
  const raw = await readFile(filePath, "utf8");
  const stripped = stripBundlerComments(raw);
  const finalCode = rewriteDefault ? normalizeDefaultExport(stripped) : stripped;
  await writeFile(filePath, finalCode, "utf8");
  return new TextEncoder().encode(finalCode);
}

function sha256Hex(bytes: Uint8Array): string {
  return new Bun.CryptoHasher("sha256").update(bytes).digest("hex");
}

const rootDir = import.meta.dir;
const repoDir = join(rootDir, "..");
const distDir = join(rootDir, "dist");
const marketplaceDir = join(repoDir, "marketplace");
const packagesDir = join(marketplaceDir, "packages");

await rm(distDir, { recursive: true, force: true });
await mkdir(distDir, { recursive: true });
// Only what this script writes. Sunrise keeps the developer key and submissions next to it.
await rm(packagesDir, { recursive: true, force: true });
await mkdir(packagesDir, { recursive: true });

const sdkBuild = await Bun.build({
  entrypoints: [join(rootDir, "sdk/index.ts")],
  outdir: distDir,
  naming: "sdk.js",
  format: "esm",
  target: "browser",
  minify: false,
});
if (!sdkBuild.success) {
  console.error("sdk build failed", sdkBuild.logs);
  process.exit(1);
}
await cleanBundle(join(distDir, "sdk.js"), false);

const compatBuild = await Bun.build({
  entrypoints: [join(rootDir, "vencord-compat/index.ts")],
  outdir: distDir,
  naming: "vencord-compat.js",
  format: "esm",
  target: "browser",
  minify: false,
});
if (!compatBuild.success) {
  console.error("vencord-compat build failed", compatBuild.logs);
  process.exit(1);
}
await cleanBundle(join(distDir, "vencord-compat.js"), false);

const distManifest: {
  id: string;
  name: string;
  version: string;
  description: string;
  readme_markdown: string;
  authors: string[];
  author_profiles: MarketplaceAuthorMeta[];
  discord_server: string | null;
  permissions: string[];
  subscribed_events: string[];
  entry: string;
}[] = [];

const catalogEntries: MarketplaceEntry[] = [];

for (const plugin of builtinPlugins) {
  if (INTERNAL_CORE_IDS.has(plugin.id)) {
    continue;
  }

  const entryPath = join(rootDir, "builtin", `${plugin.id}.ts`);
  if (DEFAULT_INSTALLED_IDS.has(plugin.id)) {
    const result = await Bun.build({
      entrypoints: [entryPath],
      outdir: distDir,
      naming: `${plugin.id}.js`,
      format: "esm",
      target: "browser",
      minify: false,
    });
    if (!result.success) {
      console.error(`plugin build failed: ${plugin.id}`, result.logs);
      process.exit(1);
    }
    await cleanBundle(join(distDir, `${plugin.id}.js`), true);
    distManifest.push({
      id: plugin.id,
      name: plugin.name,
      version: plugin.version,
      description: plugin.description,
      readme_markdown: SILENT_TYPING_META.readme_markdown,
      authors: SILENT_TYPING_META.authors.map((a) => a.name),
      author_profiles: SILENT_TYPING_META.authors,
      discord_server: SILENT_TYPING_META.discord_server,
      permissions: plugin.permissions,
      subscribed_events: plugin.subscribedEvents,
      entry: `${plugin.id}.js`,
    });
    continue;
  }

  const meta = CATALOG_METADATA[plugin.id];
  if (!meta || !meta.category) {
    console.error(`missing marketplace metadata for plugin: ${plugin.id}`);
    process.exit(1);
  }
  const pkgDir = join(packagesDir, plugin.id);
  await mkdir(pkgDir, { recursive: true });
  const result = await Bun.build({
    entrypoints: [entryPath],
    outdir: pkgDir,
    naming: `${plugin.id}.js`,
    format: "esm",
    target: "browser",
    minify: false,
  });
  if (!result.success) {
    console.error(`marketplace plugin build failed: ${plugin.id}`, result.logs);
    process.exit(1);
  }
  const bundleBytes = await cleanBundle(join(pkgDir, `${plugin.id}.js`), true);
  catalogEntries.push({
    id: plugin.id,
    name: plugin.name,
    version: plugin.version,
    author: meta.authors[0]?.name ?? "",
    authors: meta.authors,
    description: plugin.description,
    readme_markdown: meta.readme_markdown,
    category: meta.category,
    permissions: plugin.permissions,
    subscribed_events: plugin.subscribedEvents,
    sha256: sha256Hex(bundleBytes),
    signature_ed25519: null,
    owner_pubkey: null,
    discord_server: meta.discord_server,
    bundle_path_or_url: `packages/${plugin.id}/${plugin.id}.js`,
    assets: [],
    min_sunrise_version: "0.1.0",
  });
}

catalogEntries.sort((a, b) => a.name.localeCompare(b.name));

await writeFile(join(distDir, "manifest.json"), JSON.stringify(distManifest, null, 2), "utf8");
await writeFile(
  join(marketplaceDir, "index.json"),
  JSON.stringify(
    {
      schema_version: 1,
      registry_name: "Sunrise Official Catalog",
      generated_at: new Date().toISOString(),
      plugins: catalogEntries,
    },
    null,
    2,
  ),
  "utf8",
);
console.log(
  `Built ${distManifest.length} default plugin(s) into plugins/dist/ and ${catalogEntries.length} catalog plugin(s) into marketplace/`,
);
