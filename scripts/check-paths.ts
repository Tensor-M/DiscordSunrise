import { readdir, readFile, stat } from "node:fs/promises";
import { join } from "node:path";

const MAX_SHOWN = 10;

// "/users/" alone is not a path on a PC: Discord's API has routes like "/users/@me".
const USER_PATH = /(?:users\\+|[a-z]:\/+users\/+)[^\\/\0]*([\x20-\x7e]*)/gi;

/** The `Users\` paths in a file, without the user's name. */
export function findUserPaths(bytes: Buffer): string[] {
  const texts = [
    bytes.toString("latin1"),
    // UTF-16 text can start at an odd offset.
    bytes.toString("utf16le"),
    bytes.subarray(1).toString("utf16le"),
  ];
  return texts.flatMap((text) =>
    [...text.matchAll(USER_PATH)].map(([, rest]) => `Users\\...${rest}`),
  );
}

async function listBinaries(path: string): Promise<string[]> {
  if ((await stat(path)).isFile()) {
    return [path];
  }
  const names = await readdir(path, { recursive: true });
  return names.filter((name) => /\.(exe|dll)$/i.test(name)).map((name) => join(path, name));
}

/** Looks through files, and through the .exe and .dll files in folders. */
export async function checkPaths(paths: string[]): Promise<boolean> {
  const files = (await Promise.all(paths.map(listBinaries))).flat();
  if (files.length === 0) {
    console.error("no .exe or .dll to check");
    return false;
  }
  let clean = true;
  for (const file of files) {
    const found = findUserPaths(await readFile(file));
    if (found.length === 0) {
      console.log(`${file}: no user paths`);
      continue;
    }
    clean = false;
    console.error(`${file}: ${found.length} user paths`);
    for (const path of [...new Set(found)].slice(0, MAX_SHOWN)) {
      console.error(`  ${path.slice(0, 160)}`);
    }
  }
  return clean;
}

if (import.meta.main) {
  process.exit((await checkPaths(process.argv.slice(2))) ? 0 : 1);
}
