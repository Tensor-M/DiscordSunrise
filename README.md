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

## Plugins

The Marketplace reads its list from the `catalog` branch, which GitHub Actions builds from `plugins/` whenever `main` changes. To add a plugin, see [CONTRIBUTING.md](CONTRIBUTING.md).
