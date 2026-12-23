import { existsSync, readFileSync } from "node:fs";
import { resolve } from "node:path";

const REPOSITORY_DIR = resolve(process.cwd(), "..");

/** A file from outside website/. The path starts at the root of the repository. */
export function readRepoFile(path: string): string {
  const file = resolve(REPOSITORY_DIR, path);
  if (!existsSync(file)) {
    throw new Error(`${path} is missing. If it is build output, run "bun run catalog" in website/.`);
  }
  return readFileSync(file, "utf8").replaceAll("\r\n", "\n");
}

/** What is under a second-level heading, up to the next one. */
export function sectionOf(markdown: string, heading: string): string {
  const section = markdown.split(/^## /m).find((part) => part.startsWith(`${heading}\n`));
  if (!section) throw new Error(`there is no section "${heading}"`);
  return section.slice(heading.length + 1);
}

/** The code inside the first fenced block of a language. */
export function firstCodeBlock(markdown: string, lang: string): string {
  const match = markdown.match(new RegExp(`^\`\`\`${lang}\\n([\\s\\S]*?)^\`\`\`$`, "m"));
  if (!match) throw new Error(`there is no ${lang} code block`);
  return match[1];
}
