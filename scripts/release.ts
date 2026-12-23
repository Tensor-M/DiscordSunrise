// Builds what people download into target/dist/: bun scripts/release.ts
import { realpathSync } from "node:fs";
import { cp, mkdir, rm } from "node:fs/promises";
import { homedir } from "node:os";
import { join, resolve } from "node:path";
import { parseArgs } from "node:util";
import { checkPaths } from "./check-paths.ts";

const repoDir = realpathSync.native(join(import.meta.dir, ".."));
// Its own folder, so a release and a normal build do not compile everything again each time.
const targetDir = join(repoDir, "target", "release-build");
const distDir = join(repoDir, "target", "dist");
const launcher = join(targetDir, "release", "sunrise-launcher.exe");
const app = join(distDir, "sunrise.exe");
const updateInfo = join(distDir, "update.json");
const repo = "Tensor-M/DiscordSunrise";

const { values: options } = parseArgs({
  options: { key: { type: "string" }, draft: { type: "boolean" } },
});
const keyFile = options.key && resolve(options.key);
const publicKeyFile = Bun.file(join(repoDir, "scripts", "update-key.txt"));
const publicKey = (await publicKeyFile.exists()) ? (await publicKeyFile.text()).trim() : "";
const cargoToml = await Bun.file(join(repoDir, "Cargo.toml")).text();
const version = cargoToml.match(/^version = "(.+)"/m)![1];
const tag = `v${version}`;

// rustc writes source paths into panic messages, and they start with the user's folder.
// The last entry that matches a path wins.
const newPaths = [
  [homedir(), "home"],
  [process.env.RUSTUP_HOME ?? join(homedir(), ".rustup"), "rustup"],
  [process.env.CARGO_HOME ?? join(homedir(), ".cargo"), "cargo"],
  [repoDir, "sunrise"],
];
// Cargo adds these to the flags in .cargo/config.toml. RUSTFLAGS would replace them.
const rustflags = newPaths.map(([from, to]) => `--remap-path-prefix=${from}=${to}`);
// The asserts in C code have paths in them too. The C compiler reads its flags from CL as well,
// and rquickjs-sys replaces CFLAGS with its own. Here the first folder that matches wins.
const clFlags = newPaths
  .toReversed()
  .map(([from]) => `/d1trimfile:"${from}"`)
  .join(" ");

function stop(message: string): never {
  console.error(message);
  process.exit(1);
}

function run(command: string[], env: Record<string, string> = {}): void {
  const { exitCode } = Bun.spawnSync(command, {
    cwd: repoDir,
    env: { ...process.env, CL: clFlags, ...env },
    stdio: ["ignore", "inherit", "inherit"],
  });
  if (exitCode !== 0) {
    stop(`${command[0]} failed`);
  }
}

function read(command: string[]): string {
  const { exitCode, stdout } = Bun.spawnSync(command, {
    cwd: repoDir,
    stdio: ["ignore", "pipe", "inherit"],
  });
  if (exitCode !== 0) {
    stop(`${command[0]} failed`);
  }
  return stdout.toString().trim();
}

function build(what: string[], env: Record<string, string> = {}): void {
  run(
    [
      "cargo",
      "build",
      "--release",
      ...what,
      "--locked",
      "--target-dir",
      targetDir,
      "--config",
      `target.x86_64-pc-windows-msvc.rustflags=${JSON.stringify(rustflags)}`,
    ],
    { SUNRISE_UPDATE_KEY: publicKey, ...env },
  );
}

if (keyFile && !publicKey) {
  stop("scripts/update-key.txt is missing");
}
if (options.draft) {
  if (!keyFile) {
    stop("--draft needs --key");
  }
  run(["git", "fetch", "--quiet", "origin", "main"]);
  const pushed = read(["git", "rev-parse", "HEAD"]) === read(["git", "rev-parse", "origin/main"]);
  if (!pushed || read(["git", "status", "--porcelain"])) {
    stop("Commit and push everything to main first");
  }
  const releases = read(["gh", "release", "list", "--repo", repo, "--limit", "100", "--json", "tagName"]);
  if (JSON.parse(releases).some(({ tagName }: { tagName: string }) => tagName === tag)) {
    stop(`${tag} is already on GitHub, raise the version in Cargo.toml`);
  }
}

delete process.env.SUNRISE_UPDATE_URL;
run([process.execPath, "run", "--cwd", "plugins", "build"]);
build(["--workspace", "--exclude", "sunrise-app", "--features", "sunrise-runtime/ts-strip"]);
build(["-p", "sunrise-app"], { SUNRISE_CORE_DLL: join(targetDir, "release", "sunrise_core.dll") });

// Sunrise looks for its plugins, themes and catalog in these places next to the DLL.
await rm(distDir, { recursive: true, force: true });
await mkdir(distDir, { recursive: true });
for (const file of ["sunrise.exe", "sunrise-launcher.exe", "sunrise_core.dll"]) {
  await cp(join(targetDir, "release", file), join(distDir, file));
}
for (const path of [
  "plugins/dist",
  "plugins/themes",
  "marketplace/index.json",
  "marketplace/packages",
]) {
  await cp(join(repoDir, path), join(distDir, path), { recursive: true });
}

if (!(await checkPaths([distDir]))) {
  process.exit(1);
}
if (keyFile) {
  if (read([launcher, "public-key", keyFile]) !== publicKey) {
    stop("Earlier releases were signed with another key");
  }
  const url = `https://github.com/${repo}/releases/download/${tag}/sunrise.exe`;
  await Bun.write(updateInfo, read([launcher, "sign-update", app, "--url", url, "--key", keyFile]));
}
if (options.draft) {
  run([
    "gh",
    "release",
    "create",
    tag,
    app,
    updateInfo,
    "--repo",
    repo,
    "--target",
    read(["git", "rev-parse", "HEAD"]),
    "--title",
    `Sunrise ${version}`,
    "--generate-notes",
    "--draft",
  ]);
}
console.log(`Built ${distDir}`);
