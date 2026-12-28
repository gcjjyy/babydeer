# Working on Baby Deer

Baby Deer (아기사슴) is an archiver for Windows, macOS and Linux: an engine in Rust, the command
`babydeer` and a desktop app (Tauri, Svelte). This page is for agents that change the code. To
*use* the program, run `babydeer guide` or read [docs/agent-guide.md](docs/agent-guide.md).

[CONTRIBUTING.md](CONTRIBUTING.md) has the map of the folders and what is expected of a
change. Read it first, then the document for the part you change:

| Part | Read |
|---|---|
| a format, `crates/babydeer-<family>` | [ARCHITECTURE.md](docs/ARCHITECTURE.md), "Rules for format code"; [FORMATS-HOWTO.md](docs/FORMATS-HOWTO.md) |
| the command, `crates/babydeer-cli` | [CLI.md](docs/CLI.md): a contract that scripts rely on |
| the window, `apps/desktop` | [GUI.md](docs/GUI.md), [DESIGN.md](docs/DESIGN.md) |
| texts, `locales` | [TRANSLATING.md](docs/TRANSLATING.md) |

## Build and test one crate at a time

```
cargo test -p babydeer-zip --all-features
cargo clippy -p babydeer-zip --all-targets --all-features -- -D warnings
cargo fmt -p babydeer-zip
cd apps/desktop && npm test          # the window
```

The workspace is large, so test the crates you changed and `babydeer-cli`, which starts the
real program with every format (`tests/every_format.rs`).

## Rules that are easy to break

- Everything read from a file is hostile: no `unsafe`, no `unwrap` or index on it, checked
  arithmetic, and no memory reserved for a size that is merely claimed.
- Only `babydeer-core` writes to the disk. Format code hands over entries and data.
- Front ends ask the engine what a format can do (`WriteCaps`); they contain no lists of
  formats.
- Codes of errors and warnings, names of options and fields of the JSON output never change
  their meaning. New ones may be added; describe them in `docs/CLI.md`.
- The comments of the options in `crates/babydeer-cli` are the help text. After changing one,
  run `UPDATE_HELP=1 cargo test -p babydeer-cli` and translate `locales/*/help.json`.
- Every text exists in all languages. Korean uses the polite form "-어요".
- Baby Deer is an independent implementation under the MIT licence. Do not copy or translate
  GPL, LGPL or UnRAR code, and do not decompile other programs. Name the source of what you
  port.
- Fixtures are a few KB, made by a program named in the README next to them.
- Do not add a dependency if a few lines do the same. `cargo deny check` knows the permitted
  licences.
