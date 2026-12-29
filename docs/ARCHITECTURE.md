# Architecture

Baby Deer (아기사슴) is a free archive utility for Windows, macOS and
Linux with a graphical and a command-line interface on top of one engine written
in Rust.

## Goals

1. **Feature parity with Bandizip and ALZip**, including creating *and*
   extracting ALZip's own ALZ and EGG formats.
2. **One engine, three front ends**: a desktop app for people, a CLI for people
   and scripts, and a machine interface (JSON) for AI agents.
3. **Safe by construction.** Archives are hostile input. Decoders are written in
   memory-safe Rust and cannot touch the file system; one audited module decides
   what is written where.
4. **Works out of the box.** A short question-and-answer setup takes care of file
   associations, context menus and defaults, and every answer can be undone.

Non-goals: creating RAR archives (the licence forbids it), breaking passwords,
telemetry and advertising. Checking for updates is optional.

## Provenance

This is an independent implementation. It is based on public specifications,
published format documentation and permissively licensed open-source software.
No code from proprietary archivers is incorporated. [Interoperability tests](INTEROP.md)
compare the files produced by different readers. When code is ported from
a permissively licensed project, the source file names the project and its
licence, and `THIRD-PARTY-NOTICES.md` contains the full text. Copyleft sources
may be read to learn facts about a format, but no code is taken from them.

## Layout

```
crates/
  babydeer-core       traits, engine, safe extraction, editing, code pages, limits
  babydeer-codecs     compression and encryption shared by several formats
  babydeer-zip        ZIP, ZIPX and everything that is a ZIP in disguise
  babydeer-7z         7z
  babydeer-egg        EGG   (ALZip)
  babydeer-alz        ALZ   (ALZip)
  babydeer-rar        RAR   (read only)
  babydeer-unix       tar, cpio, ar, deb, rpm and single-file compressors
  babydeer-legacy     LZH, ARJ, ACE, ZPAQ, ARC, ZOO, BH, PEA, AES Crypt, UU, yEnc, BinHex
  babydeer-images     ISO, UDF and other images of discs, DMG, HFS+, APFS, FAT, exFAT, WIM,
                     SquashFS and AppImage
  babydeer-packages   CAB, MSI and other compound files, CHM, XAR and PKG, NSIS, ASAR
  babydeer-formats    registers all of the above in one Engine
  babydeer-sfx        the program that self-extracting archives begin with
  babydeer-platform   file associations, context menus, PATH, per system
  babydeer-cli        the `babydeer` command
apps/desktop         Tauri application: Rust commands in src-tauri, Svelte UI
locales/             translations shared by the CLI and the desktop app
docs/                this document, how to add a format, CLI reference
```

Format crates depend on `babydeer-core` (and `babydeer-codecs`) only, never on each
other. Front ends depend on `babydeer-formats` and `babydeer-platform`.

## The engine

A format plug-in implements three traits from `babydeer-core`:

* `FormatHandler` describes the format (extensions, capabilities), recognises
  files (`probe`) and opens or creates archives.
* `ArchiveReader` lists entries and feeds their unpacked data to an `EntrySink`.
  The reader decides the order, which makes solid archives a natural case rather
  than a special one. `fork()` hands out independent readers for parallel
  extraction, and `block()` tells which entries should stay together because they
  share a solid block. `read_raw()` hands over compressed data as it is, so that
  editing an archive does not recompress what stays.
* `ArchiveWriter` accepts entries and writes to an `Output`, which takes care of
  volumes and atomic replacement.

Three cases deserve a remark:

* **Streams such as `tar.gz`** have no table of contents. Listing them means
  decompressing everything once, so a reader opened with `defer_listing` starts
  with an incomplete list (`is_listed() == false`) and completes it in the course
  of the first `read_entries`. Extracting then takes one pass instead of two.
* **Hard links and copies** name the entry that holds the data. The engine
  resolves them by index before anything is read, passes the data to every name
  that needs it, and never looks for the target on the disk. Formats without hard
  links receive ordinary files instead.
* **Unreadable input** must not ruin a backup. When the data of a new entry cannot
  be read, the writer leaves the entry out or fills it up, records the failure and
  carries on; an error from `add` means that the archive itself is lost.

Input is a `Source`: positional reads that can be shared by any number of
threads and layered (split volumes, disk images, an archive inside an archive).
`mapped` has the two layers that images need again and again: `Extents` for files
in fragments and `Blocks` for data that is unpacked block by block, with a cache.

Everything else is common code in `babydeer-core`:

| Module      | Responsibility                                                        |
|-------------|-----------------------------------------------------------------------|
| `engine`    | recognises and opens archives, also in parts and in programs          |
| `extract`   | the only code writing extracted files; conflicts, links, metadata     |
| `sanitize`  | turns untrusted names into safe relative paths, knows which collide   |
| `display`   | shows names with hidden and direction characters made visible         |
| `origin`    | the mark of downloaded files                                          |
| `collect`   | walks input files, filters, normalises names                          |
| `ops`       | create, edit, convert, test                                           |
| `output`    | temporary files, volumes, commit                                      |
| `charset`   | detection and conversion of legacy file name encodings                |
| `password`  | known passwords, prompting, wiping                                    |
| `ctx`       | cancelling, progress, warnings, limits, number of threads             |
| `parallel`  | ordered parallel compression                                          |
| `mapped`    | files made of fragments, images made of compressed blocks             |
| `testing`   | conformance suite and mutation tests every format has to pass         |

## Extraction

**Nothing outside of the destination is written, replaced or deleted**, whatever is in
the archive, whatever is in the destination already, and whatever other programs do in
the meantime:

* A name with `..` is refused; absolute paths become relative; names that Windows
  reserves, and characters that turn the direction of writing around, are replaced.
* Folders are entered one by one, each relative to the handle of the one before, without
  following links. On Windows they stay open, so that nobody can exchange them. A link that
  is in the destination already is followed only if it leads to a folder inside.
* Symbolic links are made last, when no file can end up behind them any more, and only if
  they lead to a place inside. Hard links are made only to files of the same extraction.

**Nothing inside the destination is lost without the consent of the user:**

* A file is written under a temporary name in the folder where it belongs. It gets its
  mark and its permissions first, then the data, and its real name when it is complete,
  which network drives have to confirm before. Giving the name fails if there is something
  by now, and then the rules for conflicts apply again. What a crash leaves behind has the
  name `.babydeer-*.tmp`.
* Different entries never replace each other, even if their names become the same because
  they are cleaned or because the disk does not know upper and lower case. Of entries with
  exactly the same name, the last one counts.
* The archive itself stays, even if existing files are to be replaced and one in it has
  the same name. All that is not extracted yet would be gone otherwise.
* A stream such as `tar.gz` is extracted to a temporary folder if only its end tells what
  the right place is.

**Some things are never restored**, because they give rights, run code or hide something:
owners, access control lists, the bits setuid, setgid and sticky, devices, pipes and
sockets, extended attributes (`com.apple.*` as well, also those in AppleDouble files),
alternate data streams of NTFS, and reparse points other than symbolic links. A format must
not offer them as metadata. If a file would be incomplete without them, warn.

**The mark of a downloaded archive** ("Mark of the Web", quarantine on macOS) goes to
everything that is made from it: extracted files, the folder made for them, nested, edited
and converted archives. A folder has it before a file is in it. Only the zone is taken over,
not the address.

The number of threads changes nothing but the speed. Entries that share compressed data, or
that could get the same name, are read by one thread in their order.

## Limits

Archives lie about their size, and small ones can be enormous. `Limits` has defaults for a
person who sees the list and can cancel; programs that unpack whatever they are given set
`max_total_bytes` and `ratio_of_announced` as well.

* The sizes that the entries announce have to fit on the disk before anything is written.
  Up to there any ratio is fine: an image full of zeros is honest. Output beyond that, or
  of unknown size, must not exceed a ratio of 20,000 to 1 and leaves some space on the disk.
* The memory for decoders is a budget for the whole operation, by default a quarter of the
  installed memory. Every thread gets an equal share. Entries that need more are read
  afterwards by fewer threads, in the end by one that has the whole budget.
* The number of entries is checked while the list grows. It counts also for folders that
  are mentioned only in the names of files.

## Changing archives

**An archive is never lost, whatever fails.** The new version is written next to the old one
under a temporary name, completed, flushed to the disk, and only then takes its place. The
old one stays if an entry could not be read, if the file has changed since it was opened, or
if there is not enough space. It cannot be changed in place either if other data follows
behind its end (`ArchiveInfo::trailing_data`), because the new version would not have
them. A file that not everybody may read is not readable for others while it is being
written either. If there are several volumes, they are replaced together or not
at all.

## Rules for format code

[FORMATS-HOWTO.md](FORMATS-HOWTO.md) explains step by step how to add a format.

* No `unsafe`, no `unwrap`/`expect`/indexing on data that comes from the file, no
  arithmetic that can overflow on it. Every length is checked against what is
  really there before anything is allocated (`Source::read_vec_at` does so).
* Never print, never access the file system except through `Source`/`Output` and
  for locating sibling volumes.
* Problems with one entry are reported through its data reader so that the rest
  of the archive stays accessible. Only structural failures end an operation.
* Verify every checksum the format has. Say `unsupported_method` rather than
  returning wrong data.
* Decode a name first and split it afterwards: the byte of a backslash is also the
  second half of Chinese and Japanese characters. Pass on names as they are, even
  dangerous ones. The engine has to know about them to say why it refuses them.
* Check for cancellation at least once per 256 KiB of work.
* Archives declare how much memory they need for unpacking. Ask
  `Limits::check_decoder_memory` before allocating a dictionary, and
  `Limits::check_entries` while the list of entries grows.
* Compression levels mean the same everywhere: 0 stores, 1 is fast, 5 normal and 9
  smallest. Writers map them to the scale of the method.
* Settings of a single format go into `WriteCaps::extra` with a description. The
  engine refuses keys that are not listed there.
* Tests: unit tests for the codec with known vectors, the conformance suite,
  mutation tests, and fixtures produced by the original or another independent
  program. A writer is only done when an independent program can read its output.

## Errors

Every error has a stable code (`babydeer_core::ErrorCode`), a technical English
message and optionally the file and the entry concerned. Front ends translate by
code. Codes are part of the public interface and never change their meaning.

## Command line

`babydeer <command> [options] <archive> [files]`. Human-readable by default,
`--json` everywhere. Principles that make it pleasant for programs and AI agents:

* never waits for input unless a terminal is attached,
* results on stdout, progress and diagnostics on stderr,
* one JSON document per command with a versioned envelope, or NDJSON events with
  `--json --progress`,
* stable exit codes and error codes, each error says how to fix it,
* `babydeer guide` explains everything on one page, `babydeer schema` describes every
  command and its output.

## Desktop app

Tauri 2 with a Svelte front end. The web view has no file system or shell access;
it calls a small set of typed commands and receives progress through channels.
Strings come from `locales/`, where a test makes sure that all languages are
complete. The design language is described in [DESIGN.md](DESIGN.md).
