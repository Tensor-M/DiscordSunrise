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
}

function toPlugin(entry: any): Plugin {
  return {
    id: entry.id,
    name: entry.name,
    version: entry.version,
    category: entry.category,
    summary: PLUGIN_SUMMARIES[entry.id] ?? entry.description,
    authors: entry.authors.map((author: { name: string }) => author.name),
    permissions: entry.permissions,
    readme: entry.readme_markdown,
    sourcePath: entry.source_path,
    discordServer: entry.discord_server,
  };
}

/** What the Marketplace lists, from the same file that Sunrise downloads. */
export const marketplacePlugins: Plugin[] = JSON.parse(
  readRepoFile("marketplace/index.json"),
).plugins.map(toPlugin);
