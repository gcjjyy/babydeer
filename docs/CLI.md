# Command line

```
babydeer <command> [options] <archive> [entries or files]
```

The same program serves people at a terminal, shell scripts and AI agents.

* People get readable tables, a progress bar and questions where a decision is
  needed.
* Programs add `--json` and get exactly one JSON document on standard output.
  Nothing is ever asked when standard input is not a terminal.
* AI agents read [`babydeer guide`](#guide) first: one page with everything they
  need. There is no other interface for them.

## Conventions

* Options may stand anywhere, `--` ends them. `-o DIR`, `-oDIR`, `-o=DIR` and
  `-o:DIR` are the same.
* **Results go to standard output, everything else to standard error.**
* **Entries** are paths inside an archive, always written with `/`. An entry
  argument is an exact path, a folder (everything below it) or a pattern: `*`
  and `?` stay within one folder, `**` crosses folders, `*.txt` without a slash
  matches in every folder. A pattern that matches nothing is an error.
* **Long lists of names** come from a file or from standard input (`-`), one name per
  line, or separated by NUL with `-0`: `--entries-from` for `extract`, `cat` and
  `delete`, `--files-from` for `create` and `add`. An empty list is an error, because
  no names at all would mean everything.
* **An archive in another archive** is named by its path in it, as if the outer one
  were a folder: `backup.zip/mail/2024.7z`. It works wherever an archive is only
  read; changing it is not possible.
* **Sizes** are bytes or a number with a unit: `700M`, `4GB`, `1.44MB`. Units
  are powers of 1024.
* Existing files are never replaced silently. At a terminal you are asked;
  otherwise the command fails with `already_exists` before it changes anything,
  unless `--on-conflict` says what to do.
* New archives are written to a temporary file and moved into place when they
  are complete. A failed or cancelled command leaves no half-written archive.

### Options for every command

| Option | Meaning |
|---|---|
| `--json` | Print one [JSON document](#json) instead of text. Implies `--no-input` |
| `--progress <auto\|always\|never>` | Progress on standard error; with `--json` as one JSON object per line. Default `auto`: only at a terminal |
| `-q`, `--quiet` | Print only errors |
| `--no-input` | Never ask, fail instead. Default when standard input is not a terminal |
| `-y`, `--yes` | Answer confirmation questions with yes |
| `-C`, `--directory <DIR>` | Change to this folder first |
| `-t`, `--threads <N>` | Number of threads, 0 = automatic |
| `--lang <CODE>` | Language of messages, e.g. `ko`. JSON is always in English |
| `--color <auto\|always\|never>` | `NO_COLOR` is respected |

### Passwords

| Option | Meaning |
|---|---|
| `-p`, `--password <TEXT>` | Visible to other programs while the command runs; prefer one of the others |
| `--password-stdin` | Read the first line of standard input |
| `--password-env <NAME>` | Read an environment variable |
| `--password-file <FILE>` | Read the first line of a file |
| `--saved-passwords` | Try the passwords saved in Baby Deer. At a terminal this is the default |
| `--ask-password` | For new archives: ask for it, twice |
| `--on-encrypted <ask\|fail\|skip>` | If a password is missing. `skip` leaves encrypted files out, with the warning `skipped_encrypted` |

Without any of these you are asked at a terminal; otherwise the command fails
with `password_required`.

Letters from A to Z, digits and punctuation work everywhere. About other characters in the
passwords of ZIP, ZIPX and ALZ files programs disagree, hence the warning
`password_not_ascii`. Baby Deer opens all variants. It writes them like other programs of the
system: on Windows in the code page of the language, elsewhere in UTF-8, or in the code page
given with `--set names=cp949`.

### File names in other encodings

Old archives do not say how their file names are encoded. Baby Deer detects it.
If names look wrong, use `--encoding cp949` (or `shift_jis`, `gbk`, `big5`,
`utf-8`, `windows-1251`, `cp437`, ...). `babydeer info` shows what was detected.

## Commands

| Command | Short | Purpose |
|---|---|---|
| [`extract`](#extract) | `x` | Extract an archive |
| [`list`](#list) | `l`, `ls` | List the content |
| [`info`](#info) | `i` | Format, encryption, sizes, comment |
| [`test`](#test) | `t` | Verify all checksums |
| [`cat`](#cat) | | Print files from an archive |
| [`search`](#search) | | Find text in the files of an archive |
| [`create`](#create) | `c` | Create an archive |
| [`add`](#add-delete-rename-mkdir-comment) | `a` | Add or replace files |
| [`delete`](#add-delete-rename-mkdir-comment) | `d`, `rm` | Delete entries |
| [`rename`](#add-delete-rename-mkdir-comment) | `rn`, `mv` | Rename or move entries |
| [`mkdir`](#add-delete-rename-mkdir-comment) | | Create empty folders in an archive |
| [`comment`](#add-delete-rename-mkdir-comment) | | Show or change the archive comment |
| [`convert`](#convert) | | Repack into another format, split, join, change the password |
| [`repair`](#repair) | | Rescue what is left of a damaged archive |
| [`hash`](#hash) | `h` | Checksums of files or entries |
| [`formats`](#formats) | | Supported formats and what they can do |
| [`setup`](#setup) | | Questions and answers to set up file types and menus |
| [`config`](#config) | | Read and change settings |
| [`password`](#password) | | Manage saved passwords |
| [`open`](#open) | | Open an archive in the desktop app |
| [`schema`](#schema) | | Machine-readable description of all commands |
| [`guide`](#guide) | | Everything above in one page, written for AI agents |
| `completions` | | Completion script for a shell |

### extract

```
babydeer extract <ARCHIVE> [ENTRY]...
babydeer extract --each <ARCHIVE>...
```

| Option | Meaning |
|---|---|
| `-o`, `--output <DIR>` | Destination. Default: the current folder |
| `--folder <smart\|always\|never>` | Whether to create a folder named after the archive. `smart` (default): only if the archive has several items at its top level. With `--flat` the default is `never` |
| `--on-conflict <ask\|rename\|overwrite\|newer\|older\|skip\|fail>` | What to do about existing files. `rename` keeps both; `newer` replaces only files older than the new ones, `older` the opposite |
| `--include <PATTERN>` | Only matching files; can be repeated |
| `-x`, `--exclude <PATTERN>`, `--exclude-from <FILE>` | Leave out matching entries; can be repeated |
| `--entries-from <LIST>`, `-0`, `--null` | Take more entries from a list |
| `--strip-components <N>` | Drop the first N folders of each path |
| `--flat` | Put all files directly into the destination, without folders. If several have the same name, they get numbers. The short form of `extract --flat` is `e` |
| `--symlinks <contained\|all\|skip>` | `contained` (default) refuses links that point outside the destination |
| `--keep-broken` | Keep damaged files instead of deleting them |
| `--junk` | Also extract `__MACOSX`, `.DS_Store` and `Thumbs.db` |
| `--delete-archive` | Flush extracted files to disk before moving the archive to the trash. If anything was left out, including files skipped without `--junk`, the archive stays with the warning `archive_kept` |
| `--max-size <SIZE>`, `--max-files <N>` | Stop when the output gets larger than this |
| `--dry-run` | Show what would be extracted, write nothing |
| `--each` | Take several archives; each is extracted with the same options |

Baby Deer stops with `limit_exceeded` if much more comes out of an archive than it
announces: beyond 1 GB, that is more than 20,000 times its own size. If nobody is there
to stop it, that is with `--json`, `--no-input` or without a terminal, this also holds
for archives that announce it. `--max-size` replaces both rules.

```
babydeer extract photos.zip
babydeer extract photos.zip 2024/ '*.jpg' -o out
babydeer extract --each *.alz *.egg -o out --on-conflict skip
```

For a split archive or disc image, keep the parts in one folder and pass
just the first file, such as `backup.7z.001` or `disc.i00`. Split ISO and UDF
images use consecutive pieces named `.i00` through `.i99`. All but the last
piece must be the same size. The reader expects 2,048-byte sectors and checks
the disc length against the ISO descriptor, MDS or UDF end records.

To include audio tracks on a mixed CD, keep its CUE, CCD or MDS beside the
data and open the description file. Standalone BIN and MDF data images can
also be opened directly.

### list

```
babydeer list <ARCHIVE> [ENTRY]...
```

| Option | Meaning |
|---|---|
| `--tree` | Show as a tree |
| `--depth <N>` | Only this many levels; deeper folders are summed up |
| `--names` | Only paths, one per line. `-0`, `--null` ends them with NUL instead; without it, line breaks in names are written as `\u{a}` |
| `-x`, `--exclude <PATTERN>` | Leave out matching entries; can be repeated |
| `--sort <archive\|name\|size\|packed\|date\|type>`, `--reverse` | Order. Default `archive`: as stored |
| `--limit <N>`, `--offset <N>` | Print a part. In the JSON document, `total` says how many there are and `next_offset` how to go on |

### info

```
babydeer info <ARCHIVE>
```

Shows the format, method, encryption, volumes, name encoding, comment, number of
files and sizes, without listing the content.

### test

```
babydeer test <ARCHIVE>... [--include <PATTERN>] [--max-size <SIZE>] [--max-files <N>]
```

Decodes files and verifies their checksums without writing them to disk. By default
all files are tested. Repeat `--include` to select files by one or more patterns.
As in [extract](#extract), `--max-size` replaces the compression ratio check with
a limit on the total unpacked size of the selected files in each archive.
`--max-files` limits the number of entries in each archive before filtering.

### cat

```
babydeer cat <ARCHIVE> <ENTRY>...
```

Writes the content to standard output. `--max-bytes <SIZE>` and `--lines <A:B>`
limit it, both for each file. With `--json`, text is returned as text and anything else as Base64, up to
64 MB in total. At a terminal, files that are not text are refused, and of each file only the
first 64 MB are shown (warning `cut_off`).

### search

```
babydeer search <ARCHIVE> <TEXT>
```

Finds lines containing the text. `-e`, `--regex` treats it as a regular
expression, `-i`, `--ignore-case` ignores case, `--only <PATTERN>` restricts the files, `--names`
searches the paths instead of the content, `--context <N>` prints neighbouring
lines, `--limit <N>` stops after so many hits (default 200). Files that are not text or larger
than 64 MB are not searched; `skipped_entries` names them with the `reason`.

### create

```
babydeer create <ARCHIVE> <FILE>...
babydeer create -o <ARCHIVE> <FILE>...
babydeer create --each -f <FORMAT> <FILE>...
```

The extension decides about the format. `-o -` with `-f` writes to standard output, but not
together with `--json`, `-v` or `--delete-source`.

| Option | Meaning |
|---|---|
| `-f`, `--format <ID>` | Format, if the extension does not say it. See `babydeer formats` |
| `-l`, `--level <0-9>` | 0 stores without compression, 1 is fastest, 9 smallest. Default 5 |
| `-m`, `--method <ID>` | Compression method, e.g. `zstd` for ZIPX or `zopfli` for slower, compatible ZIP Deflate compression |
| `--encryption <ID>` | Cipher, e.g. `aes256`. Used together with a password |
| `--encrypt-names` | Hide the file names as well (7z) |
| `-v`, `--volume <SIZE>` | Split into parts of this size, at least 64 KB. An archive that fits into one part is not split |
| `--solid <yes\|no>` | Compress files as one block: smaller, but slower to open single files. EGG cannot do it together with a password or parts |
| `--comment <TEXT>`, `--comment-file <FILE>` | Archive comment |
| `--sfx` | Self-extracting Windows program, see [SFX.md](SFX.md). The name must end in `.exe`, and the format is `7z` unless `-f zip` is given |
| `--sfx-title <TEXT>`, `--sfx-message <TEXT>` | Title of its window, and what it says before it begins |
| `--sfx-folder <PATH>` | Folder it suggests: a name beside the program, or something like `%Desktop%\Photos` |
| `--sfx-run <ENTRY>` | Program (`.exe`) or installer (`.msi`) in the archive to start afterwards |
| `-x`, `--exclude <PATTERN>`, `--exclude-from <FILE>` | Leave files out; can be repeated |
| `--include <PATTERN>` | Only take matching files; can be repeated |
| `--files-from <LIST>`, `-0`, `--null` | Take more files from a list |
| `--junk` | Also add `.DS_Store`, `Thumbs.db` and the like |
| `--follow-symlinks` | Store the files links point to; formats without links always get these |
| `--prefix <DIR>` | Put everything into this folder inside the archive |
| `--contents` | Store the content of a folder without the folder itself |
| `--on-conflict <ask\|overwrite\|rename\|fail>` | If the archive already exists |
| `--test` | Test the archive afterwards |
| `--delete-source` | Move the files to the trash afterwards. Implies `--test`. They stay, with the warning `source_kept`, if any of them is not in the archive or has changed in the meantime |
| `--set <KEY=VALUE>` | Expert options of a format, e.g. `--set dictionary=64M` |
| `--each` | One archive per file or folder, next to it or in `-o <DIR>` |
| `--dry-run` | Show what would be archived, write nothing |

```
babydeer create photos.zip photos/
babydeer create backup.7z src docs -l 9 --exclude '*.log' --password-env PW --encrypt-names
babydeer create share.egg video.mp4 -v 25M
```

### add, delete, rename, mkdir, comment

```
babydeer add <ARCHIVE> <FILE>... [--to <DIR>]
babydeer delete <ARCHIVE> <ENTRY>...
babydeer rename <ARCHIVE> <OLD> <NEW> [<OLD> <NEW>]...
babydeer mkdir <ARCHIVE> <DIR>...
babydeer comment <ARCHIVE> [<TEXT> | --file <FILE> | --remove]
```

`add` accepts the compression options of `create`; `--update` replaces only
older entries. All of them take `--dry-run`, and `--backup` moves the previous
version of the archive to the trash. If another program changes the archive at the same time,
the command ends with `already_exists` and leaves its version alone. A new name that ends with `/` is a folder to move the
entry into. Split, read-only and self-extracting archives cannot be changed in place. They can be converted.

New files in an encrypted archive get its password and its encryption. If that is
ZipCrypto, which can be broken, there is a warning.

### convert

```
babydeer convert <ARCHIVE> -o <OUTPUT>
babydeer convert <ARCHIVE>... --to <FORMAT> [-o <DIR>]
```

Takes the options of `create` for compression, encryption, parts and the comment, so it
can also split (`-v 100M`) and join archives, and set, change or remove (`--new-password ''`) a password. The new one can also
come from `--new-password-env`, `--new-password-file` or `--ask-new-password`. The files
are not written to disk in between. If format and settings stay the same,
compressed data is copied as it is.

With `--sfx` and its options from `create`, the result is a self-extracting program. The
archive in it is a copy if it is ZIP or 7z and uses common methods; otherwise it is
repacked as 7z or with `--to`.

### repair

```
babydeer repair <ARCHIVE> [-o <OUTPUT>]
```

Reads the archive entry by entry and, when necessary, scans past a damaged
directory. It saves the files it can verify to `<name>.repair.<ext>` and leaves
the input untouched. If something is lost, the exit code is 1. The `outputs`
field names the new archive and `failures` lists what is missing.

For RAR the destination is `<name>.repair.zip`. On the salvage pass, a valid
inline RAR 2–4 recovery record can restore one damaged 512-byte sector in
each parity group. For RAR 5 the reader can use a single-sector backup of
a complete, unencrypted stored member. The recovery record must fit in
128 KiB and the copy must match the original CRC-32 or BLAKE2sp checksum.
Encrypted recovery headers, separate `.rev` files and multi-sector RAR 5
records are unsupported. Ordinary `test` and `extract` still report the damage.

### hash

```
babydeer hash <FILE>... [-a|--algorithm sha256,md5]
babydeer hash <ARCHIVE> --entries
babydeer hash --check <SUMS>
```

Algorithms: `crc32`, `md5`, `sha1`, `sha256` (default), `sha512`, `sha3-256`,
`blake3`, `xxh3`. The output has the format of `sha256sum`, also for names with line breaks,
or with several algorithms that of `sha256sum --tag`. A list that is being written into one of
the folders, as in `babydeer hash . > SHA256SUMS`, is left out.

`--check` reads both forms and SFV. Names are relative to the folder of the list. The exit code
is 1 if a file has changed or is missing.

### formats

`babydeer formats [--writable]` lists all formats with extensions, methods and
abilities; `babydeer formats 7z` tells everything about one, with its ciphers and the
options for `--set`.

### setup

Asks the same few questions as the first start of the desktop app: language,
which file types to open with Baby Deer, right-click menus, what to do after
extracting, and whether to make `babydeer` available in every terminal.

```
babydeer setup                      ask the questions
babydeer setup --defaults           take the recommended answers
babydeer setup --status             show the current state
babydeer setup --answers <FILE|->   JSON object with answers; see `setup --status --json`
babydeer setup --undo               remove everything Baby Deer registered
```

The desktop app handles file manager actions with `--shell-verb`. The archive actions
`extract-here`, `extract-smart` and `extract-folder` correspond to `babydeer extract`
with `--folder never`, `--folder smart` and `--folder always`, respectively. All three
extract beside each archive. Calls that relied on `extract-here` choosing a folder
automatically in 0.2.0 should use `extract-smart`.

### config

`babydeer config [list]`, `config get <KEY>`, `config set <KEY> <VALUE>`,
`config unset <KEY>`, `config path`. The desktop app uses the same file.

The command itself only follows `language`, `threads` and, in a terminal,
`useSavedPasswords`. The defaults in `create.*` and `extract.*` are those of the
desktop app, so that a script does the same on every computer: `babydeer create`
never moves the originals to the trash because of a setting.

The desktop keys `extract.maxFiles` and `extract.maxMib` take whole numbers.
Zero restores the engine default. `create.dateSuffix` accepts `none`, `date`,
`datetime` or `custom` for suggested names. With `custom`, set `create.nameTemplate`
to a file name without a path or archive extension, for example
`backup_%Y%m%d_{name}_%H%M%S`. Include `{name}` once. Local time codes are
`%Y` (year), `%y` (two-digit year), `%m` (month), `%d` (day), `%H`, `%M` and
`%S` (hour, minute and second). Use `%%` for a percent sign. The limit is 128
characters. The desktop defaults to hiding names when creating a password-protected
archive in a format that supports it. The command still uses `--encrypt-names`.

To cap desktop expansion at 2 GiB, run `babydeer config set extract.maxMib 2048`.
The following preferences also apply to the desktop app only.

| Key | Meaning |
|---|---|
| `accent` | `green` (default), `blue` or `violet` |
| `autoPictures` | Start in thumbnail view for folders with a majority of pictures, at least three |
| `extract.closeWindow` | Close an idle window after successful extraction without warnings or skipped files |
| `extractPresets` | Up to 12 local right-click actions. Each has a unique `name` of up to 48 characters, an absolute `path`, `folder` (`smart`, `always` or `never`) and `conflicts` (`ask`, `rename` or `skip`). Settings transfer leaves them on this machine. |
| `checkUpdates` | Check GitHub for a newer version on startup |
| `autoInstallUpdates` | With `checkUpdates` enabled, download and verify the release and install after ten idle seconds on the start screen |

All four switches in this table default to false. The CLI itself does not check
for or install updates.

### password

`babydeer password list|add|remove`. Passwords are kept in the credential store
of the operating system, never in a file. `list` shows names, not passwords.

### open

`babydeer open [ARCHIVE]` starts the desktop app.

### schema

Describes the program for programs, made from the definitions it works with.

| Command | Content |
|---|---|
| `babydeer schema` | Index: commands, common options, exit codes, codes of errors and warnings, the envelope |
| `babydeer schema <COMMAND>` | Arguments and options of a command, and the JSON Schema of the `data` it prints |
| `babydeer schema --all` | Everything, about 80 KB |

The text of messages may change, everything in the schema is stable.

### guide

`babydeer guide` prints [the page for AI agents](agent-guide.md). The folder
[`skills/babydeer`](../skills/babydeer) can be copied to where an agent looks for skills, such
as `~/.claude/skills/` or `~/.agents/skills/`.

### completions, help

`babydeer completions <bash|zsh|fish|powershell|elvish>` prints a script for the shell.
`babydeer help <COMMAND>` explains a command, `babydeer help --all` all of them, and
`babydeer help --man [<COMMAND>]` prints a page for `man`.

## JSON

With `--json`, every command prints exactly one document in one line, also after wrong usage,
Ctrl+C or a bug (at a terminal it is indented). Standard error stays empty unless progress
is wanted.

```json
{
  "schema": 1,
  "command": "extract",
  "ok": false,
  "error": {
    "code": "password_required",
    "message": "the archive is encrypted",
    "path": "/home/me/secret.7z",
    "hint": "Pass the password with --password-env, --password-file or --password-stdin."
  },
  "warning_count": 0,
  "warnings": [],
  "data": { "...": "depends on the command" }
}
```

* `ok` is true exactly if the exit code is 0. `error` is there if it is not.
* `error`, each of the `warnings` and each of the `failures` have the same form: `code`
  (stable) and `message` (English, may change), and where they apply `path` (a file on disk),
  `entry` (a path in the archive) and `hint`.
* `data` may be there together with an error, if part of the work was done. It comes last,
  because many programs cut off long outputs.
* Lists of names and problems end after 100 items; the number beside them (`failure_count`,
  `output_count`, `deleted_count` ...) counts all. `entries`, `plan`, `hits`, `sums` and
  `archives` are always complete.
* Sizes are in bytes. Times are in RFC 3339 and UTC; those of formats that store no zone, such
  as old ZIP archives, are taken as local time.
* `command` has the full name of the command also if a short form was used. It is empty if there
  is no such command. `--help` and `--version` are `help` and `version` with a `text`.
* What does not apply or is not known is left out. New fields may be added at any time; `schema`
  changes only if one disappears or gets another meaning.
* Characters that nobody sees, or that turn the direction of a text around, are written as
  escapes. On Windows, if the console does not use UTF-8, all characters except ASCII are.

| Command | Most important fields of `data` |
|---|---|
| `extract` | `files`, `bytes`, `archives[]`: `archive`, `destination`, `files`, `skipped`, `failures[]`, `outputs[]`, `plan[]` with `--dry-run` |
| `list` | `format`, `total`, `files`, `folders`, `size`, `packed_size`, `next_offset`, `entries[]`: `path`, `type`, `size`, `modified`, `encrypted` ... |
| `info` | `format`, `format_name`, `methods[]`, `encrypted`, `names_encrypted`, `encoding`, `comment`, `files`, `size`, `packed_size`, `volumes[]`, `can_edit` |
| `test` | `files`, `bytes`, `archives[]`: `archive`, `intact`, `failures[]` |
| `cat` | `files[]`: `entry`, `size`, `truncated`, `text` or `base64` |
| `search` | `hit_count`, `truncated`, `files`, `skipped`, `skipped_entries[]`: `entry`, `reason`, `hits[]`: `entry`, `line`, `text`, `start`, `end` |
| `create` | `files`, `bytes`, `packed_size`, `archives[]`: `archive`, `format`, `failures[]`, `outputs[]`, `plan[]` with `--dry-run` |
| `add`, `delete`, `rename`, `mkdir` | `changed`, `size_before`, `size`, `failures[]`, `added[]`, `replaced[]`, `deleted[]`, `renamed[]` |
| `comment` | `comment`, `changed` |
| `convert` | `archives[]`: `archive`, `from`, `format`, `packed_size_before`, `packed_size`, `encrypted`, `outputs[]` |
| `repair` | `intact`, `files`, `bytes`, `outputs[]`, `failures[]` (what is lost) |
| `hash` | `files`, `failures[]`, `sums[]`: `path`, `algorithm`, `value` |
| `formats` | `formats[]`: `id`, `name`, `extensions[]`, `writable`, `create` |
| `setup` | `steps[]`, `questions[]`, `file_types[]` |
| `config`, `password` | `path`, `settings`; `names[]` |
| `guide`, `help`, `completions`, `version` | `text` |

Paths in `destination` and `outputs` are absolute. With `--progress always`, one object per
line appears on standard error, at most four in a second, and a last one at the end:

```json
{"event":"progress","done_bytes":1048576,"total_bytes":7340032,"done_entries":3,"total_entries":20,"entry":"docs/a.pdf","speed":52428800,"remaining":1}
```

## Exit codes

| Code | Meaning | Error codes |
|---|---|---|
| 0 | Everything done | |
| 1 | Done, but some files failed; see the list of failures | `partial_failure` |
| 2 | Wrong usage | `invalid_argument` |
| 3 | A file or entry does not exist | `not_found`, `missing_volume` |
| 4 | Not supported | `unknown_format`, `web_page`, `empty_file`, `unsupported_format`, `unsupported_method`, `unsupported_operation` |
| 5 | The archive is damaged | `corrupt_archive`, `checksum_mismatch`, `truncated_archive` |
| 6 | Password missing or wrong | `password_required`, `wrong_password` |
| 7 | Something is in the way | `already_exists` |
| 8 | Reading or writing failed | `permission_denied`, `disk_full`, `file_too_large`, `name_too_long`, `io_error` |
| 9 | Refused for safety | `unsafe_path`, `limit_exceeded` |
| 70 | Bug in Baby Deer | `internal_error` |
| 130 | Cancelled | `cancelled` |

A warning, such as a time that could not be set, never changes the exit code. `babydeer schema`
lists the codes of all warnings as `warning_codes`.
