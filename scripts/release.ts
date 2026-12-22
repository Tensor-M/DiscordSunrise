// Builds what people download into target/dist/: bun scripts/release.ts
import { realpathSync } from "node:fs";
import { cp, mkdir, rm } from "node:fs/promises";
import { homedir } from "node:os";
import { join } from "node:path";
import { checkPaths } from "./check-paths.ts";

const repoDir = realpathSync.native(join(import.meta.dir, ".."));
// Its own folder, so a release and a normal build do not compile everything again each time.
const targetDir = join(repoDir, "target", "release-build");
const distDir = join(repoDir, "target", "dist");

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

function run(command: string[]): void {
  const { exitCode } = Bun.spawnSync(command, {
    cwd: repoDir,
    env: { ...process.env, CL: clFlags },
    stdio: ["ignore", "inherit", "inherit"],
  });
  if (exitCode !== 0) {
    console.error(`${command[0]} failed`);
    process.exit(1);
  }
}

run([process.execPath, "run", "--cwd", "plugins", "build"]);
run([
  "cargo",
  "build",
  "--release",
  "--workspace",
  "--features",
  "sunrise-runtime/ts-strip",
  "--locked",
  "--target-dir",
  targetDir,
  "--config",
  `target.x86_64-pc-windows-msvc.rustflags=${JSON.stringify(rustflags)}`,
]);

// Sunrise looks for its plugins, themes and catalog in these places next to the DLL.
await rm(distDir, { recursive: true, force: true });
await mkdir(distDir, { recursive: true });
for (const file of ["sunrise-launcher.exe", "sunrise_core.dll"]) {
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
console.log(`Built ${distDir}`);
