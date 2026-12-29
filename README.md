<p align="center"><img src="assets/brand/icon.svg" width="112" alt=""></p>

<h1 align="center">Baby Deer</h1>

<p align="center">
A free archiver for Windows, macOS and Linux.<br>
It opens nearly every archive, creates the common ones,<br>
and handles ALZip's ALZ and EGG in both directions.
</p>

<p align="center">
<a href="https://github.com/gcjjyy/babydeer/releases/latest">Download</a> |
<a href="#macos-screenshots">macOS screenshots</a> |
<a href="docs/CLI.md">Command line</a> |
<a href="docs/agent-guide.md">For AI agents</a> |
<a href="README.ko.md">한국어 (아기사슴)</a>
</p>

[![Baby Deer on macOS with recently opened ZIP, 7z, EGG, ALZ and TAR.GZ archives](docs/images/macos/en/start.webp)](docs/images/macos/en/start.webp)

**Install on macOS with [Homebrew](https://brew.sh):**

```sh
brew tap gcjjyy/tap
brew install --cask gcjjyy/tap/babydeer
```

For Windows, Linux and the disk image for macOS, see [Download](#download).

## macOS screenshots

**Find a photo without extracting the whole archive.** Click *Images* below the color bar, then switch to *Pictures* to see photos from every folder. Select the ones you want and extract just those files.

[![Fifteen photos from three national parks in the thumbnail grid, with a sunrise over the Tetons selected](docs/images/macos/en/pictures.webp)](docs/images/macos/en/pictures.webp)

### Preview and search

Preview pictures, text, music and video inside an archive. Search by name, date, size or text, and read text from PDF and Office documents.

<p align="center">
  <a href="docs/images/macos/en/archive.webp"><img src="docs/images/macos/en/archive.webp" width="49%" alt="File sizes by type and a preview of Lake Sherburne"></a>
  <a href="docs/images/macos/en/search.webp"><img src="docs/images/macos/en/search.webp" width="49%" alt="Nine files between 1 and 2 MB modified September 12–14"></a>
</p>

### Extract from Finder

Right-click an archive and open **Quick Actions** (빠른 동작) or **Services**.
Choose **Extract here** (여기에 풀기) to unpack beside the archive, **Smart extract** (알아서 풀기)
to create a folder only when needed, or **Extract to…** (다른 폴더에 풀기…) to pick a destination.

[![Finder’s Quick Actions submenu with six Baby Deer commands for the selected ZIP file, shown in Korean](docs/images/macos/finder.webp)](docs/images/macos/finder.webp)

### Protect file names as well as contents

Choose 7z, enter a password and keep *Hide the file names, too* enabled. Anyone opening the archive needs the password to see the file list.

<p align="center">
  <a href="docs/images/macos/en/create.webp"><img src="docs/images/macos/en/create.webp" width="49%" alt="Creating National Parks.7z with file name encryption enabled"></a>
  <a href="docs/images/macos/en/locked.webp"><img src="docs/images/macos/en/locked.webp" width="49%" alt="Password prompt before listing the contents of National Parks.7z"></a>
</p>

### Extract or convert several archives at once

Drop several archives into the window. Extract them together, or choose *Convert all* to turn a mix of EGG, TAR.GZ, ALZ and 7z archives into separate ZIP files.

<p align="center">
  <a href="docs/images/macos/en/batch.webp"><img src="docs/images/macos/en/batch.webp" width="49%" alt="Four archives ready to extract, queue or convert"></a>
  <a href="docs/images/macos/en/convert.webp"><img src="docs/images/macos/en/convert.webp" width="49%" alt="Converting the four archives to ZIP"></a>
</p>

### Check the results

Review extracted files in the job queue and retry failed jobs. To check a download, paste the published checksum and Baby Deer highlights the matching file.

<p align="center">
  <a href="docs/images/macos/en/finished.webp"><img src="docs/images/macos/en/finished.webp" width="49%" alt="Four completed extraction jobs and twelve extracted files"></a>
  <a href="docs/images/macos/en/hash.webp"><img src="docs/images/macos/en/hash.webp" width="49%" alt="A SHA-256 checksum matches Glacier.egg"></a>
</p>

Photos by [David Restivo, National Park Service](https://npgallery.nps.gov/SearchResults/albumid/D46EE835-1DD8-B71B-0B6ECE170829F39F).

[First launch](docs/images/setup-light.webp) · [Extraction progress](docs/images/progress-light.webp) · [Finder extraction window](docs/images/task-light.webp) · [File icons](docs/images/file-icons.webp)

## More features

* **Old names come out right.** Archives from Korea, Japan, China or Eastern Europe often do
  not say how their file names are written. Baby Deer works it out from all names together and
  lets you choose if it was wrong.
* **Archives can be changed.** Add, delete, rename and move files in place, set or change the
  password, convert, split, join, repair.
* **Extract to a fresh folder** to keep new files separate from existing ones.
* **It is careful with your files.** Nothing is replaced without asking, nothing lands
  outside the folder you chose, an archive is only replaced after the new one is complete,
  and files from the internet stay marked as such.
* **It fits into your system.** Double click, right-click menu and drag and drop. Six short
  questions at the first start set everything up; one answer connects all archive types.
* **The same engine works in a terminal** and answers programs in JSON.
* No ads or accounts. Update checks contact GitHub only on request or if enabled in Settings.

## Download

| System | File |
|---|---|
| Windows 10 and 11 | `BabyDeer_x.y.z_x64-setup.exe`, `…_arm64-setup.exe` |
| macOS 13.3 and later | `BabyDeer_x.y.z_universal.dmg` |
| Linux | `.deb`, `.rpm`, `.AppImage` for x86-64 and ARM64 |
| Only the command line | `babydeer-x.y.z-<system>.zip` or `.tar.gz` |

They are on the [page of the latest release](https://github.com/gcjjyy/babydeer/releases/latest).

For **automatic updates**, enable startup checks and automatic installation under
*Settings > About*. Both start off. After verifying a signed release, the start
screen gives you ten seconds to cancel. Starting work or leaving the screen
defers installation. The operating system may ask for permission.

On macOS, `brew install --cask gcjjyy/tap/babydeer` installs both the app and the command from the
[shared Homebrew tap](https://github.com/gcjjyy/homebrew-tap).

If you installed from the previous tap, [switch to the shared tap](https://github.com/gcjjyy/homebrew-tap#move-from-an-older-tap--기존-탭에서-옮기기) once.

To enable [Finder actions](#extract-from-finder), put Baby Deer in Applications and choose
the commands you want under *Settings > Right-click menu* in Baby Deer.
Press Space in Finder to preview an archive.

The cask links `man babydeer` and completions for zsh, bash and fish.
Use `brew upgrade --cask gcjjyy/tap/babydeer` to update a Homebrew installation.

> **The downloads are not signed with paid certificates yet**, so the system warns you.
> Windows: *More info*, then *Run anyway*. (Where Smart App Control is switched on, Windows
> refuses all such programs.) macOS: open Baby Deer once, then choose *Open Anyway* in *System
> Settings > Privacy & Security*. You can check that a file was built from this source code by
> the public workflow: `gh attestation verify <file> --repo gcjjyy/babydeer`

## Formats

| | Create, change and open | Open |
|---|---|---|
| Everyday | **ZIP**, ZIPX, **7z**, **EGG**, **ALZ** | **RAR** (versions 1.3 to 7) |
| Linux and macOS | **TAR**, alone or with GZ, XZ, ZST, BZ2, LZ4, LZ, LZMA, BR or Z, and all of these for single files | CPIO, AR |
| Packages and documents | JAR, CBZ; APK, DOCX, EPUB and other files that are ZIP archives inside can be changed | DEB, RPM, PKG, XIP, XAR, ASAR, installers made with NSIS |
| Windows | CAB (create and open) | MSI, WIM, SWM, ESD, CHM, old Office files |
| Disc images | **ISO** (create and open) | UDF, [split ISO and UDF (I00)](docs/CLI.md#extract), [uncompressed CDSpace LCD](docs/formats/lcd.md), BIN/CUE, IMG/CCD, MDF/MDS, standalone BIN and MDF data images, NRG, ISZ, DAA, fixed and dynamic VHD, **DMG**, images with FAT, exFAT, HFS+ or APFS, SquashFS, AppImage, snap |
| Older and rare ones | LZH (LHA), ZPAQ | ARJ, PMA, ACE, ARC, PAK, ZOO, BH, PEA, HA |
| Single files | | UUE (including UUencoded `.enc` attachments), XXE, Base64, attachments of MIME mails, yEnc, BinHex; files encrypted by AES Crypt |

Support for passwords (AES, LEA and the old ZipCrypto), split archives and
self-extracting archives varies by format. Baby Deer can open password-protected
RAR 1.x and 2.x archives with the original password. [Repair](docs/CLI.md#repair)
can use recovery records in RAR 2–4 and certain small RAR 5 archives.
Baby Deer also extracts ZIPX entries
compressed with packMP3 (MPEG-1 Layer III), WinZip JPEG (sequential scans)
and lossless WavPack (RIFF/WAVE). See the [compatibility checks](docs/INTEROP.md#zip-and-zipx).
A ZIP, 7z, EGG or ALZ archive can also become a
[Windows program that extracts itself](docs/SFX.md).

`babydeer formats` prints the complete list with methods, ciphers and options.

RAR archives can be opened but not created: the licence of RAR does not allow others to do
that. Of the methods of EGG, AZO is read but not written, because compressing with it is
covered by a Korean patent until 2029.

### About ALZ and EGG

Baby Deer reads and writes both, written from published descriptions and from experiments
with archives, without code of ESTsoft. How they work is described in
[docs/formats](docs/formats). EGG, ALZ and ALZip are names of ESTsoft Corp.; Baby Deer is not
connected with ESTsoft.

ESTsoft [states](https://altools.co.kr/service/FAQ?no=262) that the EGG format and its
module belong to it, that commercial use needs its approval, and that the algorithm in its
module must not be used to develop compression into EGG. Baby Deer contains nothing of that
module. If you want to use EGG commercially, read that page first and form your own opinion.

## Command line

```console
$ babydeer extract photos.zip
$ babydeer create backup.7z Documents Pictures --password-stdin --encrypt-names
$ babydeer list old.alz
$ babydeer convert old.alz new.zip
```

The desktop app can put the command `babydeer` into every terminal (the last question of the setup).
Everything it can do is in [docs/CLI.md](docs/CLI.md).

### For AI agents and scripts

* `babydeer guide` explains the program on one page, written for language models.
* `--json` gives one JSON document per command, with stable codes for errors and a hint what
  to do about each. `babydeer schema` describes every command and its output.
* Nothing is ever asked if there is no terminal, and nothing is overwritten unless you say so.
* Names from archives are shown so that hidden characters cannot deceive anybody.

To tell an assistant about it, add this line to its instructions:

> Use the command `babydeer` for archives. Run `babydeer guide` first: it explains the command
> on one page.

[`skills/babydeer`](skills/babydeer) is the same as a skill.

## Languages

The window, the menus and the command line speak English, 한국어, 日本語, 简体中文, 繁體中文, Deutsch,
Español, Français, Italiano, Português (Brasil), Polski, Türkçe, Русский, Українська,
Tiếng Việt and Bahasa Indonesia. English and Korean are the originals; if something
sounds odd in another language, a correction is welcome.

A new one needs no programming: [docs/TRANSLATING.md](docs/TRANSLATING.md).

## Building it yourself

You need [Rust](https://rustup.rs), Node.js 22 or later, and on Linux the packages
`libwebkit2gtk-4.1-dev librsvg2-dev build-essential pkg-config`.

```sh
cargo build --release -p babydeer-cli      # the command line program
cd apps/desktop
npm ci
npm run tauri build                       # the desktop app and its installers
```

[CONTRIBUTING.md](CONTRIBUTING.md) says how the project is organised, and
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) how it works.

## Security

Archives come from strangers. The readers are written in Rust without `unsafe` code and
cannot touch the file system; one module decides what is written where. What Baby Deer promises
and how to report a weakness: [SECURITY.md](SECURITY.md).

## Licence

[MIT](LICENSE). Parts were ported from other free projects, which are named in
[THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md). The licences of all libraries come with
every download.

Baby Deer is an independent project with no affiliation with the makers of Bandizip
or ALZip. It includes no code from either program. See the [interoperability checks](docs/INTEROP.md).
