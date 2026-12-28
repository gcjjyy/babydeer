# Adding a format

A format is a module that implements three traits of `babydeer-core`. It turns bytes
into other bytes and leaves everything else to the engine: file names, conflicts,
links, permissions, passwords, limits, threads, temporary files. The smallest
complete example is
[`TestBox`](../crates/babydeer-core/src/testing/test_box.rs), about 550 lines with
encryption, volumes, comments, links and editing.

Formats live in a crate of their own or, if they are small, in the crate of their
family. They depend on `babydeer-core` and `babydeer-codecs`, never on each other.
`babydeer-formats` lists all handlers in one `Engine`. Write down what you find out
about the format in the module documentation, with links to the specification.

## 1. `FormatHandler`: what it is

* `formats()` returns a static `FormatInfo` with id, extensions and, if you can
  write it, `WriteCaps`. The front ends build their options from it and the engine
  refuses everything that is not in there, so promise only what works. Without
  `symlinks` you get the files that links point to instead of the links.
* `probe()` looks at the first 64 KiB, and at more through `Probe::source` only if it
  has to. Say `CERTAIN` after checking more than a signature, `WEAK` if the signature
  is short, `NAME_ONLY` if nothing but the extension speaks for the format. The best
  answer is tried first.
* `open()` and `create()` return the reader and the writer.
* `embedded_magic()` lets the engine find the archive in a self-extracting program,
  together with `embedded_magic_offset()` if the signature is not at the beginning. What
  precedes the archive is cut off before `open()`, and a program that is put in front of
  a new one does not change any position of `Output`.
* `first_volume()` and `volume_name()` are for formats with a naming scheme of their
  own. `name.ext.001` works without them, and `volume_naming()` lets options choose
  between several. If the last volume gets the chosen name, as in ZIP archives, an
  archive cannot be split and self-extracting at the same time; return
  `program_volume_name()` for those if the volumes can also be plain pieces.

## 2. `ArchiveReader`: getting data out

* Build the list of entries in `open()`. Decode names that are not Unicode with one
  `NameDecoder` for the whole archive, because a single name says little about its
  code page. If the separator is a backslash, use `decode_windows_path`: that byte is
  also the second half of Chinese and Japanese characters. Do not clean names in any
  other way. `..`, absolute paths and hidden characters are the business of the
  engine, which has to know about them.
* Metadata that the archive does not have stays `None`. Links go into `EntryKind`.
* `read_entries()` calls `deliver()` for every selected entry, in the order of the
  data. Hand over `Err` for an entry that cannot be read and go on. Return an error
  yourself only if nothing after it can be read either.
* Wrap decoders in `VerifyingReader`, which compares size and CRC-32. Compare every
  other checksum the format has as well.
* `fork()` returns another reader for a second thread, `block()` the number of the
  solid block. Forks share the list of entries in an `Arc`.
* A stream without a table of contents, such as `tar.gz`, may leave the list open if
  `OpenOptions::defer_listing` is set, see `is_listed()`.
* Read through `Source`. `read_vec_at` checks the length before it allocates, `slice`
  and `mapped` make a source of a part, of fragments, or of compressed blocks.
* Before a decoder allocates its dictionary, ask `ctx.limits().check_decoder_memory`.
  Return the error as it is: the engine then reads this entry on fewer threads.
* Passwords come from `Passwords::unlock`, which remembers what worked and asks the
  user if necessary. Derive a key once per salt, not once per entry.

## 3. `ArchiveWriter`: putting data in

* `add()` gets one entry at a time. Read its data through `ProgressReader`; if the size
  has to be known first, use `EntryData::sized`.
* **A file that cannot be read must not ruin the archive.** Leave the entry out, or fill
  it up if its header is written already, and record an `InputFailure`.
* The same input gives the same archive on any number of threads.
  `parallel::OrderedPool` compresses pieces in parallel and returns them in order.
* `Output` takes care of volumes, of the disk being full, and of replacing an old
  archive only after the new one is complete. It can seek back, also into an earlier
  volume. If something has to wait in a temporary file, make it in `Output::folder`.
* If something does not fit into the format, like a time before 1980, warn with
  `Ctx::warn`. Never lose it silently.
* `finish()` writes the trailer and calls `Output::commit`.
* With `read_raw()` in the reader and `EntryData::Raw` in the writer, editing takes over
  compressed data as it is. That is worth the effort for every format that can be
  edited.

## 4. Tests

1. `Conformance::new(handler, "id").all(300)` creates, reads, edits, damages and cancels
   archives of all kinds, as far as `WriteCaps` says that the format can do it. Formats
   that are only read use `testing::mutate` with a few real archives.
2. Archives made by other programs, as small as possible, in `tests/fixtures` with a README
   that says how they were made. If there is no program for the format, take the examples
   of its specification.
3. Another program has to be able to read what you write. Such tests need the program, so
   they are skipped where it is missing.
4. Known vectors for every codec, and archives with a wrong size, a wrong checksum, a huge
   length, and a table that refers to itself.

## 5. Rules

The complete list is in [ARCHITECTURE.md](ARCHITECTURE.md#rules-for-format-code). In
short: no `unsafe`; nothing from a file is used as an index, a length or an operand
before it has been checked; no output; no access to files except through `Source` and
`Output`; say `unsupported_method` rather than return wrong data; let the user cancel at
least once per 256 KiB. Code may be ported from projects with a permissive licence, which
are named at the top of the file and in `THIRD-PARTY-NOTICES.md`. From others only facts
about the format may be learned.
