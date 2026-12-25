# Contributing to Port Sync

## Reporting a problem

Include the Windows, Proton VPN, qBittorrent and Port Sync versions. Describe the action you took, what you expected and the status you saw. For display problems, include the theme and scaling percentage. For port detection, a redacted sample of the log format helps.

Remove passwords, local paths, account names, IP addresses and identifiers. Never attach `qbit-pass.txt` or full VPN logs. Send vulnerabilities through the [private reporting channel](SECURITY.md).

## Changing something

1. Branch from `main`. Keep sync behavior in `src/sync.rs`, log handling in `src/proton.rs` and Web UI calls in `src/qbit.rs`.
2. In the tray, keep network calls off the UI thread. Pair each state with readable text and a next step. Check keyboard access, display scaling and Windows contrast themes. The [design guide](docs/DESIGN.md) covers fonts, icons and covers.
3. Keep existing `sync.log` wording compatible. Document deliberate changes in [Usage](docs/USAGE.md).
4. Use ASCII in PowerShell files for Windows PowerShell 5.1 compatibility. Keep the installer usable from a caller's session. Avoid adding a process-wide `exit`.
5. For a release, update `Cargo.toml`, `Cargo.lock`, `assets/app.manifest`, the project page, download links and `CHANGELOG.md` together. Include dependency and font licenses in the downloads.

Rebuild the private app fonts after changing their WOFF2 sources.

```sh
python -m pip install -r docs/art/requirements.txt
python docs/art/build-fonts.py
```

## Building and testing

You need Rust (the version in `tools/versions.psd1`, with the `x86_64-pc-windows-msvc` toolchain) and the Visual Studio Build Tools for its linker.

```powershell
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test                      # the sync against a stand-in Web UI, and the built program
cargo build --release           # target\release\port-sync.exe
```

While you work, `cargo build --profile fast` writes `target\fast\port-sync.exe` with the same optimization. After an edit it takes about 3 s where the release build takes 30 s, for a slightly larger program. Check the release build before you open a PR.

The tests also run against a real qBittorrent when you point them at a throwaway Web UI; they change its listening port, so don't use the one you torrent with. On Linux or WSL with `qbittorrent-nox`:

```sh
sh tests/start-qbittorrent.sh test-pass
PORT_SYNC_TEST_QBIT_URL=http://127.0.0.1:8080 PORT_SYNC_TEST_QBIT_PASS=test-pass cargo test
```

The installer has its own checks, PSScriptAnalyzer and Pester:

```powershell
(Import-PowerShellDataFile tools/versions.psd1).Modules |
    ForEach-Object { Install-Module $_.Name -RequiredVersion $_.Version -Scope CurrentUser -Force -SkipPublisherCheck }
./tools/lint.ps1   # PSScriptAnalyzer with ./PSScriptAnalyzerSettings.psd1, and the ASCII check
./tools/test.ps1   # tests/install.Tests.ps1, against target\release\port-sync.exe
```

`tests/install.Tests.ps1` registers real scheduled tasks (2.x and 1.x installs to migrate from), writes your Run key and deletes `%LOCALAPPDATA%\port-sync`; it only runs elevated on Windows, and is meant for CI. Don't run it where port-sync is installed.

`tools/versions.psd1` pins Rust, cargo-about, Pester, PSScriptAnalyzer, Python and qbittorrent-nox for CI, the scripts and the dev kit. `tools/third-party-licences.ps1` writes `THIRD-PARTY-LICENSES.txt`, and `tools/build-offline.ps1` the offline zip, as the release does.

In the PR, say what you ran it against.

## Developing offline

Each release has `port-sync-<version>-dev-windows-x64.zip`: the source at that tag, plus every Rust crate `Cargo.lock` names (`offline\cargo\vendor`), Pester and PSScriptAnalyzer (`offline\powershell`), the font tools’ Python wheels for CPython 3.13 on Windows x64 (`offline\python`), their licences, and the release's `THIRD-PARTY-LICENSES.txt`. Unzip it, then in the `port-sync-<version>-dev` folder:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\offline\setup.ps1
```

It needs no network. It checks for Rust, Windows PowerShell 5.1, PowerShell 7 and Python 3.13 and says what's missing, points cargo at the kit's crates, checks the bundled modules load in both PowerShells, installs the wheels into `.venv` with `pip install --no-index`, then prints the commands for the build, the tests, the lint, the desktop fonts and the offline ZIP. The kit doesn't include Rust, the Visual Studio Build Tools, PowerShell, Python or Git; `offline\README.md` lists the versions CI uses, with a link to each installer. The tests against a real qBittorrent need `qbittorrent-nox` on Linux, so in the kit they run against the stand-in only.

`tools/build-dev-kit.ps1` builds the kit and needs the internet. It takes the versions from `tools/versions.psd1`, `Cargo.lock` and `docs/art/requirements.txt`, the files CI reads, and the `offline` workflow checks each release's kit with the network cut off and cargo's cache empty.

## Release checks

Run CI and the **release** workflow on the same commit. The workflow runs the offline installation and developer kit tests, verifies the changelog version, and prepares the executable, two ZIP files and SHA-256 checksums in `port-sync-release`. It also attests the executable and the ZIPs, so anyone can check that a download came from this workflow with `gh attestation verify port-sync.exe --repo Real-Fruit-Snacks/port-sync`. Publish the exact files from the artifact: a rebuilt file fails that check. Review those artifacts and publish them under the maintainer account with a matching `vX.Y.Z` tag and release notes. Pushing a tag alone does not publish anything.

## Style

Use `cargo fmt` and keep the PowerShell files at four spaces per indent with CRLF endings. Give status messages a concrete next step. Keep `--version` machine-readable and avoid terminal color codes in redirected output.
