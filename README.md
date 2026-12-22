# DiscordSunrise

Client mod, theme loader, and plugin runtime for Discord Phoenix on Windows.

## Build

Requires the Rust MSVC toolchain and Bun.

```powershell
bun run --cwd plugins build
cargo build --release --workspace --features sunrise-runtime/ts-strip
```

## Run

```powershell
.\target\release\sunrise-launcher.exe launch
```

Pass `--safe-mode` to start without user plugins or themes, or `verify-binary <path-to-Discord.exe>` to check locator compatibility against a Phoenix build.

## Release

```powershell
bun scripts/release.ts
```

This runs the build above without the paths of your PC in the files, and puts everything people need into `target/dist`. It fails if an `.exe` or `.dll` still has a `Users\` path in it. Do not give out files from `target/release`: they contain the name of your user folder.

GitHub Actions does the same for tags that start with `v`, or when you start the Release workflow by hand, and keeps the files as an artifact of the run. It does not publish a release.

## Plugins

The Marketplace reads its list from the `catalog` branch, which GitHub Actions builds from `plugins/` whenever `main` changes. To add a plugin, see [CONTRIBUTING.md](CONTRIBUTING.md).
