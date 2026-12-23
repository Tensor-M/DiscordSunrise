import { readRepoFile } from "../lib/repo-docs.ts";
import { PLUGIN_SUMMARIES } from "./plugin-summaries.ts";

/** The categories in the order Sunrise's Marketplace has them. */
export const CATEGORIES = ["Privacy", "Utility", "Chat", "Appearance"] as const;

export interface Plugin {
  id: string;
  name: string;
  version: string;
  category: string;
  summary: string;
  authors: string[];
  permissions: string[];
  readme: string;
  sourcePath: string;
  discordServer: string | null;
  /** Comes with Sunrise, so it is not in the Marketplace. */
  isPreinstalled: boolean;
}

function toPlugin(entry: any, isPreinstalled: boolean): Plugin {
  return {
    id: entry.id,
    name: entry.name,
    version: entry.version,
    category: entry.category ?? "Privacy",
    summary: PLUGIN_SUMMARIES[entry.id] ?? entry.description,
    authors: entry.authors.map((author: string | { name: string }) =>
      typeof author === "string" ? author : author.name,
    ),
    permissions: entry.permissions,
    readme: entry.readme_markdown,
    sourcePath: entry.source_path ?? `plugins/builtin/${entry.id}.ts`,
    discordServer: entry.discord_server,
    isPreinstalled,
  };
}

/** What the Marketplace lists, from the same file that Sunrise downloads. */
export const marketplacePlugins: Plugin[] = JSON.parse(
  readRepoFile("marketplace/index.json"),
).plugins.map(
  (entry: any) => toPlugin(entry, false),
);

export const preinstalledPlugins: Plugin[] = JSON.parse(
  readRepoFile("plugins/dist/manifest.json"),
).map(
  (entry: any) => toPlugin(entry, true),
);

export const allPlugins: Plugin[] = [...preinstalledPlugins, ...marketplacePlugins].sort((a, b) =>
  a.name.localeCompare(b.name),
);
