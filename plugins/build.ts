import { cp, mkdir, readFile, rename, rm, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { builtinPlugins } from "./builtin/index.ts";
import { loadCommunityPlugins } from "./community.ts";
import {
  CATALOG_METADATA,
  SILENT_TYPING_META,
  TESTED_IDS,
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
  source_path: string;
  discord_server: string | null;
  bundle_path_or_url: string;
  assets: { path: string; sha256: string; source: string }[];
  min_sunrise_version: string;
  released_at?: string;
}

const DEFAULT_INSTALLED_IDS = new Set(["silent-typing"]);
const INTERNAL_CORE_IDS = new Set(["no-track"]);
const PLUGIN_EXTERNALS = ["@sunrise/sdk", "@sunrise/sdk/jsx-runtime"];
const DEFAULT_MIN_SUNRISE_VERSION = "0.3.0";
const MAX_PACKAGE_BYTES = 512 * 1024;
// Sunrise downloads up to 8 MiB.
const MAX_INDEX_BYTES = 6 * 1024 * 1024;

/** Without the comments that say which file the code came from. */
async function cleanBundle(filePath: string): Promise<Uint8Array> {
  const raw = await readFile(filePath, "utf8");
  const code = raw.replace(/^\/\/ \S+\.[jt]sx?\n/gm, "");
  await writeFile(filePath, code, "utf8");
  return new TextEncoder().encode(code);
}

function sha256Hex(bytes: Uint8Array): string {
  return new Bun.CryptoHasher("sha256").update(bytes).digest("hex");
}

const rootDir = import.meta.dir;
const repoDir = join(rootDir, "..");
const distDir = join(rootDir, "dist");
const marketplaceDir = join(repoDir, "marketplace");
const allPluginsDir = join(repoDir, "marketplace-all");
const packagesDir = join(allPluginsDir, "packages");

await rm(distDir, { recursive: true, force: true });
await mkdir(distDir, { recursive: true });
await rm(packagesDir, { recursive: true, force: true });
await mkdir(packagesDir, { recursive: true });

const sdkBuild = await Bun.build({
  entrypoints: [join(rootDir, "sdk/index.ts")],
  outdir: distDir,
  naming: "sdk.js",
  format: "esm",
  target: "browser",
  minify: true,
});
if (!sdkBuild.success) {
  console.error("sdk build failed", sdkBuild.logs);
  process.exit(1);
}
await cleanBundle(join(distDir, "sdk.js"));

const compatBuild = await Bun.build({
  entrypoints: [join(rootDir, "vencord-compat/index.ts")],
  outdir: distDir,
  naming: "vencord-compat.js",
  format: "esm",
  target: "browser",
  minify: true,
  external: PLUGIN_EXTERNALS,
});
if (!compatBuild.success) {
  console.error("vencord-compat build failed", compatBuild.logs);
  process.exit(1);
}
await cleanBundle(join(distDir, "vencord-compat.js"));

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

const sources = [
  ...builtinPlugins.map((plugin) => ({
    plugin,
    entry: `builtin/${plugin.id}.ts`,
    sourcePath: `plugins/builtin/${plugin.id}.ts`,
    meta: CATALOG_METADATA[plugin.id],
  })),
  ...(await loadCommunityPlugins()).map(({ plugin, entry, meta }) => ({
    plugin,
    entry,
    sourcePath: `plugins/community/${plugin.id}`,
    meta,
  })),
];

for (const { plugin, entry, sourcePath, meta } of sources) {
  if (INTERNAL_CORE_IDS.has(plugin.id)) {
    continue;
  }

  const entryPath = join(rootDir, entry);
  if (DEFAULT_INSTALLED_IDS.has(plugin.id)) {
    const result = await Bun.build({
      entrypoints: [entryPath],
      outdir: distDir,
      naming: `${plugin.id}.js`,
      format: "esm",
      target: "browser",
      minify: true,
      external: PLUGIN_EXTERNALS,
    });
    if (!result.success) {
      console.error(`plugin build failed: ${plugin.id}`, result.logs);
      process.exit(1);
    }
    await cleanBundle(join(distDir, `${plugin.id}.js`));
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
  }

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
    minify: true,
    external: PLUGIN_EXTERNALS,
  });
  if (!result.success) {
    console.error(`marketplace plugin build failed: ${plugin.id}`, result.logs);
    process.exit(1);
  }
  const builtPath = join(pkgDir, `${plugin.id}.js`);
  const bundleBytes = await cleanBundle(builtPath);
  if (bundleBytes.length > MAX_PACKAGE_BYTES) {
    console.error(`${plugin.id} has ${bundleBytes.length} bytes, ${MAX_PACKAGE_BYTES} are allowed`);
    process.exit(1);
  }
  const sha256 = sha256Hex(bundleBytes);
  // Every version has its own name, so an older catalog still finds the package it describes.
  const packagePath = `packages/${plugin.id}/${sha256.slice(0, 16)}.js`;
  await rename(builtPath, join(allPluginsDir, packagePath));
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
    sha256,
    source_path: sourcePath,
    discord_server: meta.discord_server,
    bundle_path_or_url: packagePath,
    assets: [],
    min_sunrise_version: meta.min_sunrise_version ?? DEFAULT_MIN_SUNRISE_VERSION,
    released_at: meta.released_at,
  });
}

catalogEntries.sort((a, b) => a.name.localeCompare(b.name));

await writeFile(join(distDir, "manifest.json"), JSON.stringify(distManifest, null, 2), "utf8");
async function writeCatalog(dir: string, plugins: MarketplaceEntry[]): Promise<void> {
  const index = JSON.stringify(
    { schema_version: 1, registry_name: "Sunrise Official Catalog", plugins },
    // Sunrise cannot read a catalog with half of a surrogate pair in it.
    (key, value) => {
      if (typeof value === "string" && !value.isWellFormed()) {
        throw new Error(`the catalog has a broken character in ${key}: ${JSON.stringify(value)}`);
      }
      return value;
    },
    2,
  );
  if (Buffer.byteLength(index) > MAX_INDEX_BYTES) {
    throw new Error(`the catalog is larger than ${MAX_INDEX_BYTES} bytes`);
  }
  await writeFile(join(dir, "index.json"), index, "utf8");
}

const published = catalogEntries.filter(
  ({ id, source_path }) => TESTED_IDS.has(id) || source_path.startsWith("plugins/community/"),
);
await rm(marketplaceDir, { recursive: true, force: true });
await mkdir(join(marketplaceDir, "packages"), { recursive: true });
for (const { bundle_path_or_url: path } of published) {
  await cp(join(allPluginsDir, path), join(marketplaceDir, path));
}
await writeCatalog(marketplaceDir, published);
await writeCatalog(allPluginsDir, catalogEntries);
console.log(
  `Built ${published.length} tested plugin(s) into marketplace/ and all ${catalogEntries.length} into marketplace-all/`,
);
