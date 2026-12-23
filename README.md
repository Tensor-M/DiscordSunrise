# DiscordSunrise

Adds a plugin Marketplace to Discord Phoenix, Discord's native app for Windows.

**[getsunrise.dev](https://getsunrise.dev)**

> [!WARNING]
> Sunrise is in early development. Expect bugs, and there is no download yet. Discord does not allow client mods, so don't use it on an account you can't lose.

## Build

You need [Rust](https://rustup.rs) with its MSVC toolchain and [Bun](https://bun.sh).

```powershell
bun run --cwd plugins build
cargo build --release --workspace --features sunrise-runtime/ts-strip
$env:SUNRISE_CORE_DLL = "target\release\sunrise_core.dll"
cargo build --release --workspace --features sunrise-runtime/ts-strip
```

Then open `target\release\sunrise.exe` and press **Install**.

## More

- [Make a plugin](CONTRIBUTING.md)
- [Make a release](scripts/README.md)
- [Work on the website](website/README.md)
