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

This uploads `sunrise.exe` and `update.json` as a draft release. Everyone gets the update once you publish it.

After the first release, set `DOWNLOAD_URL` in `website/src/site.ts` to `https://github.com/Tensor-M/DiscordSunrise/releases/latest/download/sunrise.exe`.
