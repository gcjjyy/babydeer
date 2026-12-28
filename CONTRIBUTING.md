# Contributing to Baby Deer

Bug reports, translations, formats and patches are welcome. For anything larger than a
correction please open an issue first, so that nobody works for nothing.

## Reporting a problem

`babydeer info FILE` and `babydeer test FILE` say what Baby Deer thinks of an archive; their
output is often all we need. Attach the archive only if it contains nothing private. For
security problems see [SECURITY.md](SECURITY.md).

## Getting started

You need [Rust](https://rustup.rs) and, for the desktop app, [Node.js](https://nodejs.org)
22 or newer and the
[packages Tauri needs](https://tauri.app/start/prerequisites/) on your system.

```
cargo build                       # the engine and the babydeer command
cargo test --all-features         # all tests that need no window
cargo clippy --all-targets --all-features -- -D warnings
cargo fmt --all
```

Cargo leaves out the desktop app unless you ask for it (`-p babydeer-gui`), because it needs
the packages of Tauri. The interface runs in a browser without the rest of the program, which
is the quickest way to work on it: see [apps/desktop/README.md](apps/desktop/README.md).

| Folder | Content |
|---|---|
| `crates/babydeer-core` | the engine: opening, extracting, creating, editing; everything that touches the disk |
| `crates/babydeer-codecs` | compression and encryption used by several formats |
| `crates/babydeer-*` | one crate per family of formats |
| `crates/babydeer-sfx` | the program in self-extracting archives, see [docs/SFX.md](docs/SFX.md) |
| `crates/babydeer-app` | what the command line and the window have in common: settings, texts, jobs |
| `crates/babydeer-cli` | the `babydeer` command |
| `crates/babydeer-platform` | file types, menus and the search path of each system |
| `apps/desktop` | the window (Svelte) and its Rust side (Tauri) |
| `locales` | all texts, one folder per language |
| `docs` | how it is built and why |

[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) explains how the parts fit together, and
[docs/FORMATS-HOWTO.md](docs/FORMATS-HOWTO.md) how to add a format.

## What we expect from a change

* It has a test that fails without it. For formats this means archives made by other
  programs, and other programs reading what Baby Deer writes.
* It never makes extraction less careful. Whatever an archive contains, nothing outside of
  the chosen folder is written, replaced or deleted.
* Output does not depend on the number of threads or on the time of day.
* Files from strangers are hostile until proven otherwise: no `unsafe`, no `unwrap` on what
  comes from a file, no memory reserved for sizes a file merely claims.
* Comments say why. Names and messages use plain words.
* One topic per commit, with a message in the imperative ("Read comments of ZIP archives").

## Where knowledge about formats may come from

Baby Deer is an independent implementation under the MIT licence, and it has to stay one.

* Specifications, experiments with archives, and source code under MIT, BSD, Apache, ISC,
  zlib or similar licences may be used. Name the project, its address and its licence at
  the top of the file, and in the pull request.
* From GPL and LGPL code you may learn how a format works, but do not copy or translate it.
* Do not use the source of UnRAR, or anything derived from it. Its licence forbids using it
  to write a program that creates RAR archives, which does not go together with ours.
* Do not decompile or disassemble other programs for Baby Deer.

## Translations

See [docs/TRANSLATING.md](docs/TRANSLATING.md). No programming is needed.

## Releases

1. Describe the version in `CHANGELOG.md`, and write its number into `Cargo.toml` and
   `apps/desktop/package.json`.
2. Start the workflow *Release* by hand: `gh workflow run release.yml`. Without a tag it
   publishes nothing, but builds everything, installs it on fresh machines and uses it. Look
   at the pictures in its artifacts `try-*`: a check does not see that a button is hidden.
3. Push the tag, `v1.2.3`. The workflow makes a draft of the release with the files, their
   checksums and a proof of where they were built. Look at it, then publish it.

### Signing releases

Keep the private updater key outside the checkout and back it up securely. The
tag workflow reads `BABYDEER_UPDATER_KEY` from GitHub Actions secrets. Its public
counterpart lives in `apps/desktop/src-tauri/tauri.conf.json`. Replacing that key
prevents installed clients from trusting subsequent packages. The release signer
binds each package to its version and writes `latest.json` before checksumming and
attesting the artifacts.

For macOS Developer ID signing, set `APPLE_CERTIFICATE` (base64 PKCS#12),
`APPLE_CERTIFICATE_PASSWORD` and `APPLE_SIGNING_IDENTITY`. For notarization, add
`APPLE_ID`, `APPLE_PASSWORD` (app-specific) and `APPLE_TEAM_ID`. For Windows signing,
configure `WINDOWS_CERTIFICATE` (base64 PFX) and `WINDOWS_CERTIFICATE_PASSWORD`.
Only tagged builds import certificates. Without platform credentials the macOS
bundle is ad hoc signed and Windows uses the classic menu.

## Licence

By sending a change you agree that it is published under the [MIT licence](LICENSE).
