# Self-extracting programs

A self-extracting program is a ZIP, 7z, EGG or ALZ archive with a small Windows program in front of
it. Whoever gets it needs nothing else to unpack it. It is made with "Self-extracting
program" in the interface, or with

```
babydeer create photos.exe photos --sfx --sfx-title "Summer" --sfx-folder "%Desktop%\Photos"
babydeer create travel.exe photos --format egg --sfx --test
babydeer convert photos.zip --sfx
```

Baby Deer can also open the result as an archive. For ZIP, 7-Zip and `unzip` can
read the entries directly. `unzip` may report the extra bytes at the beginning.

## What it does

The window shows a title, a message and the folder, which can be changed. While it
extracts, it can be cancelled. It asks for the password, up to three times, and what to
do about files that are there already. In the end it offers to open the folder, or starts
the file chosen with `--sfx-run`. Its texts are English or Korean, like Windows itself.

| Setting | Option | If empty |
|---|---|---|
| Title | `--sfx-title` | Name of the program |
| Message | `--sfx-message` | A sentence about the folder |
| Folder | `--sfx-folder` | Beside the program; a new folder if there are several files, or if something is started |
| Afterwards | `--sfx-run` | Nothing is started |

* A folder is a path that begins beside the program, or with one of `%Desktop%`,
  `%Documents%`, `%ProgramFiles%` and `%Temp%`. Other variables, drives, servers and `..`
  are refused, also by the program itself.
* Only a program (`.exe`) or an installer (`.msi`) from the archive can be started, by its
  exact path, and only if it was extracted just now: a file that was there before is not
  started. No command line and no shell is involved. Its working directory is the folder
  with the files.
* `%Temp%` stands for a new folder in it, which is deleted when the started program has
  ended.
* The program never asks for administrator rights by itself. If the folder needs them, it
  says so and offers to extract as administrator, or to choose another folder. What is
  started afterwards still has the rights that the program began with, and asks for more
  itself if it needs them.

## Without a window

| Switch | Meaning |
|---|---|
| `/S` or `/auto` | Extract without a window and without questions |
| `/D=folder` | Extract to this folder |
| `/P=password` | Password of the archive. Other programs can see it while this one runs |
| `/Y` | Replace existing files; without it, both are kept |
| `/NORUN` | Do not start anything afterwards |
| `/?` | Show this list |

As in all Windows programs with a window, the command prompt does not wait for the end
unless asked to: `start /wait photos.exe /S`. Errors go to the standard error stream.

| Exit code | Meaning |
|---|---|
| 0 | Everything was extracted |
| 1 | There was an error; what could be extracted is there |
| 2 | Cancelled |

## Limits

* The program needs Windows 10 or later, 32 or 64 bit, also on ARM.
* Windows does not start programs of 4 GB and more. Baby Deer refuses to make them; split
  the archive (`-v 1G`), or make an ordinary one.
* In a split archive, the first part is the program and keeps its name: `photos.exe`,
  `photos.exe.002`, `photos.exe.003`. All of them have to be in one folder. Other
  archivers find the parts after renaming the first one to `photos.exe.001`.
* To stay small, the program only unpacks what Baby Deer writes into ZIP, 7z, EGG and ALZ. When an
  archive is converted, compressed data is copied if the program knows the method, and
  compressed again otherwise.
* The program is not signed, and a signature of its own would not cover the archive. Sign
  the finished file with `signtool` if you need one. This does not disturb the archive:
  signatures stand behind it.

## Building

The program is the crate `crates/babydeer-sfx`; the same crate is the library that puts it
in front of archives. It has to be built first, and then Baby Deer with its path in the
environment variable `BABYDEER_SFX_STUB`:

```
rustup target add i686-pc-windows-msvc
set RUSTFLAGS=-C target-feature=+crt-static
cargo build --package babydeer-sfx --profile sfx --target i686-pc-windows-msvc
set RUSTFLAGS=
set BABYDEER_SFX_STUB=C:\path\to\target\i686-pc-windows-msvc\sfx\babydeer-sfx.exe
cargo build --release
```

* The program is built for 32 bit, because this runs everywhere. `crt-static` makes it
  independent of the runtime library of Visual C++, which many computers do not have.
* Any system can make self-extracting programs, but the program itself is best built on
  Windows. On Linux, the target `i686-pc-windows-gnu` works with MinGW.
* `--package babydeer-sfx` matters: together with other crates, Cargo would add their code
  pages, time zones and compression methods.
* A Baby Deer built without the variable works as usual, but `create --sfx` says that it
  cannot make self-extracting programs, `babydeer formats` does not list the ability, and
  the interface does not offer it.

`.github/workflows/release.yml` does this for all systems: the job `self-extracting` builds
the program on Windows, and the others download it. `ci.yml` builds and tests both on
Windows.

## Layout

```
program | settings | archive
```

The settings begin with `BabyDeer SFX` and are described in `crates/babydeer-sfx/src/config.rs`.
Positions in the archive count from its own beginning. The program finds the settings where
its last section ends, so nothing has to be patched into it.
