# DiscordSunrise

Adds a plugin Marketplace to Discord Phoenix, Discord's native app for Windows.

**[getsunrise.dev](https://getsunrise.dev)**

> [!WARNING]
> Sunrise is in early development, so expect bugs. Discord does not allow client mods, so don't use it on an account you can't lose.

> [!NOTE]
> This project is vibecoded. If you dislike the practice, this is not for you.

## Install

Download [sunrise.exe](https://github.com/Tensor-M/DiscordSunrise/releases/latest/download/sunrise.exe), open it and press **Install**. It is not code-signed yet, so Windows may ask you to confirm first.

## Build

You need [Rust](https://rustup.rs) 1.100 or newer with its MSVC toolchain and [Bun](https://bun.sh) 1.3.14.

```powershell
bun run --cwd plugins build
cargo build --release --workspace --features sunrise-runtime/ts-strip
$env:SUNRISE_CORE_DLL = "target\release\sunrise_core.dll"
cargo build --release --workspace --features sunrise-runtime/ts-strip
```

The app is `target\release\sunrise.exe`.

## More

- [Make a plugin](CONTRIBUTING.md)
- [Make a release](scripts/README.md)
- [Work on the website](website/README.md)
