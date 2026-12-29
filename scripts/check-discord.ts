import { createHash } from "node:crypto";
import { createWriteStream } from "node:fs";
import { appendFile, mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Readable } from "node:stream";
import { pipeline } from "node:stream/promises";
import { createBrotliDecompress } from "node:zlib";

const NEWEST =
  "https://updates.discord.com/distributions/phoenix/manifests/latest?channel=stable&platform=win&arch=x64";
const repoDir = join(import.meta.dir, "..");

async function get(url: string): Promise<Response> {
  const response = await fetch(url);
  if (!response.ok) {
    throw new Error(`${url} answered ${response.status}`);
  }
  return response;
}

async function download(folder: string): Promise<string> {
  const { full } = await (await get(NEWEST)).json();
  console.log(`The newest Discord is ${full.host_version.join(".")}`);
  const packed = Buffer.from(await (await get(full.url)).arrayBuffer());
  if (createHash("sha256").update(packed).digest("hex") !== full.package_sha256) {
    throw new Error("The download is broken");
  }
  const archive = createWriteStream(join(folder, "discord.tar"));
  await pipeline(Readable.from([packed]), createBrotliDecompress(), archive);
  const tar = Bun.spawnSync(["tar", "-xf", "discord.tar", "files/Discord.exe"], {
    cwd: folder,
    stdio: ["ignore", "inherit", "inherit"],
  });
  if (tar.exitCode !== 0) {
    throw new Error("Could not unpack Discord");
  }
  return join(folder, "files", "Discord.exe");
}

const folder = await mkdtemp(join(tmpdir(), "discord-"));
try {
  const exe = await download(folder);
  const { exitCode, stderr } = Bun.spawnSync(
    ["cargo", "run", "--release", "--locked", "-p", "sunrise-launcher", "--", "verify-binary", exe],
    { cwd: repoDir, stdio: ["ignore", "ignore", "pipe"] },
  );
  const text = stderr.toString();
  console.log(exitCode === 0 ? "Everything Sunrise needs is in it" : text);
  if (exitCode !== 0 && process.env.GITHUB_STEP_SUMMARY) {
    const problems = text.slice(text.lastIndexOf("error: "));
    await appendFile(process.env.GITHUB_STEP_SUMMARY, `\`\`\`\n${problems}\n\`\`\`\n`);
  }
  process.exitCode = exitCode;
} finally {
  await rm(folder, { recursive: true, force: true });
}
