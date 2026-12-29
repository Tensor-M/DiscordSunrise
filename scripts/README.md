# Make a release

```powershell
bun scripts/release.ts
```

This builds Sunrise into `target/dist` without the paths of your PC in the files, and fails if any are left. Do not give out files from `target/release`: they contain the name of your user folder. GitHub Actions runs the same script for tags that start with `v`, or when you start the Release workflow by hand.

## Signing key

Sunrise updates itself from the latest GitHub release and only accepts updates signed with your key. Make the key once:

```powershell
[Convert]::ToHexString([Security.Cryptography.RandomNumberGenerator]::GetBytes(32)) | Set-Content <key file>
cargo run --release -p sunrise-launcher -- public-key <key file> | Set-Content scripts/update-key.txt
```

Commit `scripts/update-key.txt`. Keep the key file out of the repo and back it up: without it, installed copies cannot be updated anymore.

## Upload

Raise `version` in `Cargo.toml`, push to `main` and run:

```powershell
bun scripts/release.ts --key <key file> --draft
```

This uploads `sunrise.exe` and `update.json` as a draft release. Once you publish it, Sunrise finds it within five minutes and shows the update button after the download.

## New versions of Discord

GitHub Actions downloads the newest Discord every day and runs:

```powershell
bun scripts/check-discord.ts
```

It fails if Sunrise cannot find something in it, or if a function that Sunrise hooks has changed, and lists what. For a version you already have:

```powershell
cargo run --release -p sunrise-launcher -- verify-binary <path to Discord.exe>
```

The exit code is 2 if something is missing and 1 if the check itself failed.

Each hook has a row in `crates/sunrise-hooks/src/hook_list.rs` with the number of arguments that Discord's function takes. A hook without a row stays off.
