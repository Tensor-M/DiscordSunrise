import { existsSync, readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import type { SunrisePlugin } from "./sdk/index.ts";
import { builtinPlugins } from "./builtin/index.ts";
import type { MarketplaceCategory, PluginCatalogMeta } from "./catalog-metadata.ts";
import DISCORD_HOSTS from "./discord-hosts.json";

const CATEGORIES: MarketplaceCategory[] = ["Privacy", "Utility", "Chat", "Appearance"];
// Sunrise gives a plugin these when it is installed. EXTERNAL_FETCH is missing because
// `network:` names the servers.
const PERMISSIONS = new Set([
  "STORE_READ",
  "GATEWAY_LISTEN",
  "GATEWAY_MUTATE",
  "GATEWAY_REPLAY",
  "REST_SEND",
  "REST_INTERCEPT",
  "UI_SLOTS",
  "STYLESHEETS",
  "STORAGE_KV",
  "STORAGE_SECRETS",
  "COMMANDS",
  "KEYBINDS",
  "LOCAL_IPC",
  "MESSAGE_BOX",
  "MESSAGE_SEND",
  "MEDIA_CONTROL",
  "ACCOUNT_ACTIONS",
  "VOICE_VOLUME",
  "ADD_EXPRESSIONS",
  "MESSAGE_DELETE",
]);
// Windows cannot make files with the last names, whatever comes after them.
const RESERVED_IDS = /^(code-highlight|con|prn|aux|nul|com\d|lpt\d)$/;
const MAX_README_BYTES = 64 * 1024;
const MAX_NAME_LENGTH = 40;
const MAX_DESCRIPTION_LENGTH = 200;
const MIN_SUNRISE_VERSION = "0.4.2";
const HOST = "network:";
const HOST_NAME = /^(?!.*\.(localhost|local|lan|internal|home\.arpa)$)([a-z0-9]([a-z0-9-]*[a-z0-9])?\.)+[a-z][a-z0-9-]*$/;
const USES_FETCH = /\.fetch\b|\bfetch\s*[(,}]/;
const FETCHED_URL = /\bfetch\s*\(\s*["'`](\w+):\/\/([^"'`$/?#]+)(?=["'`/?#])/g;
const INVITE = /^https:\/\/discord\.gg\/[A-Za-z0-9-]{1,64}$/;

export interface CommunityPlugin {
  plugin: SunrisePlugin<any>;
  /** Its file, seen from the plugins folder. */
  entry: string;
  meta: PluginCatalogMeta;
}

function isText(value: unknown): value is string {
  return typeof value === "string" && value.trim() !== "";
}

export function findHostProblems(permissions: string[], code: string): string[] {
  const hosts = permissions.filter((name) => name.startsWith(HOST)).map((name) => name.slice(HOST.length));
  const problems: string[] = [];
  for (const host of hosts) {
    if (DISCORD_HOSTS.some((known) => host === known || host.endsWith(`.${known}`))) {
      problems.push(`${host} belongs to Discord, so plugins cannot connect to it`);
    } else if (!HOST_NAME.test(host)) {
      problems.push(`${HOST}${host} must have the exact name of a public server, like ${HOST}api.example.com`);
    }
  }
  if (USES_FETCH.test(code) && hosts.length === 0) {
    problems.push(`fetch needs ${HOST} and the name of the server in permissions`);
  }
  for (const [, scheme, host] of code.matchAll(FETCHED_URL)) {
    if (scheme !== "https") problems.push(`fetch can only use https, not ${scheme}://${host}`);
    else if (hosts.length > 0 && !hosts.includes(host.toLowerCase())) {
      problems.push(`${HOST}${host} is missing in permissions`);
    }
  }
  return problems;
}

function readCode(folder: string): string {
  return readdirSync(folder, { recursive: true, encoding: "utf8" })
    .filter((file) => /\.[jt]sx?$/.test(file))
    .map((file) => readFileSync(join(folder, file), "utf8"))
    .join("\n");
}

/** Everything that is wrong with a plugin in plugins/community, in words for its author. */
export function findProblems(
  folder: string,
  plugin: SunrisePlugin<any> | undefined,
  meta: any,
  taken: ReadonlySet<string>,
): string[] {
  if (!plugin) return ["index.ts must have `export default definePlugin({ ... })`"];
  const problems: string[] = [];
  const need = (isFine: unknown, problem: string) => {
    if (!isFine) problems.push(problem);
  };
  need(/^[a-z0-9][a-z0-9-]{1,63}$/.test(folder), "the folder name may only have a-z, 0-9 and -");
  need(!RESERVED_IDS.test(folder), `${folder} is a reserved name`);
  need(plugin.id === folder, `the id in index.ts is ${plugin.id}, but the folder is ${folder}`);
  need(isText(plugin.name), "name is empty");
  need(
    String(plugin.name).length <= MAX_NAME_LENGTH,
    `name has more than ${MAX_NAME_LENGTH} characters`,
  );
  need(
    !taken.has(folder) && !taken.has(String(plugin.name).toLowerCase()),
    "another plugin has this id or name",
  );
  need(/^\d+\.\d+\.\d+$/.test(plugin.version), "version must look like 1.0.0");
  need(isText(plugin.description), "description is empty");
  need(
    String(plugin.description).length <= MAX_DESCRIPTION_LENGTH,
    `description has more than ${MAX_DESCRIPTION_LENGTH} characters`,
  );
  for (const permission of plugin.permissions) {
    need(
      PERMISSIONS.has(permission) || permission.startsWith(HOST),
      `${permission} is not a permission a plugin can have here`,
    );
  }
  need(CATEGORIES.includes(meta?.category), `category must be one of ${CATEGORIES.join(", ")}`);
  need(
    Array.isArray(meta?.authors) &&
      meta.authors.length > 0 &&
      meta.authors.every((author: any) => isText(author?.name)),
    'authors must look like [{ "name": "you" }]',
  );
  need(
    meta?.discord_server == null || INVITE.test(meta.discord_server),
    "discord_server must be a https://discord.gg/ link",
  );
  return problems;
}

export async function loadCommunityPlugins(
  folder = join(import.meta.dir, "community"),
): Promise<CommunityPlugin[]> {
  if (!existsSync(folder)) return [];
  const taken = new Set(builtinPlugins.flatMap((p) => [p.id, p.name.toLowerCase()]));
  const plugins: CommunityPlugin[] = [];
  for (const { name } of readdirSync(folder, { withFileTypes: true }).filter((e) => e.isDirectory())) {
    const dir = join(folder, name);
    const file = ["index.ts", "index.tsx"].find((f) => existsSync(join(dir, f)));
    const missing = ["plugin.json", "README.md"].filter((f) => !existsSync(join(dir, f)));
    if (!file) missing.push("index.ts");
    if (missing.length > 0) {
      throw new Error(`plugins/community/${name} has no ${missing.join(" and no ")}`);
    }
    const plugin: SunrisePlugin<any> | undefined = (await import(join(dir, file!))).default;
    const meta = JSON.parse(readFileSync(join(dir, "plugin.json"), "utf8"));
    const readme = readFileSync(join(dir, "README.md"), "utf8").replaceAll("\r\n", "\n");
    const problems = findProblems(name, plugin, meta, taken);
    if (Buffer.byteLength(readme) > MAX_README_BYTES) problems.push("README.md is larger than 64 KB");
    if (plugin) problems.push(...findHostProblems(plugin.permissions, readCode(dir)));
    if (!plugin || problems.length > 0) {
      throw new Error(`plugins/community/${name}: ${problems.join("; ")}`);
    }
    taken.add(name).add(plugin.name.toLowerCase());
    plugins.push({
      plugin,
      entry: `community/${name}/${file}`,
      meta: {
        category: meta.category,
        authors: meta.authors.map((a: any) => ({ name: a.name, ...(isText(a.role) && { role: a.role }) })),
        discord_server: meta.discord_server ?? null,
        readme_markdown: readme,
        min_sunrise_version: MIN_SUNRISE_VERSION,
      },
    });
  }
  return plugins;
}
