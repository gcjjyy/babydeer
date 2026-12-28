# Desktop app

How the screens are built and behave. Look and colours are in
[DESIGN.md](DESIGN.md), the interface to Rust is
[`types.ts`](../apps/desktop/src/lib/api/types.ts).

## Frame

One window shows one thing at a time: the start screen, an archive, a new
archive, settings, or setup. There are no modal dialogs. What would be a dialog
elsewhere is either a full view with a way back, or a **panel** that rises from
the doorstep and leaves the rest visible.

```
┌──────────────────────────────────────────────────────────────┐
│ header: home, name, search, actions                          │ 48
│ strip: what is inside, one patch per kind                    │ 28
│ legend                                                       │ 24
├──────────────────────────────────────────────────────────────┤
│                                                              │
│ content                                                      │
│                                                              │
├──────────────────────────────────────────────────────────────┤
│ doorstep: where things go                      [Main action] │ 64
└──────────────────────────────────────────────────────────────┘
```

Default size 960 × 640, smallest 640 × 440. Below 760 px the preview pane is
hidden and less important columns disappear. Everything mirrors correctly for
right-to-left languages (logical CSS properties only). A new window has the size and
the position of the last one, a little aside if that one is still there. The first one is
in the middle of the screen, clear of taskbar and dock; on Linux the window manager
decides.

The doorstep is the same component everywhere. From left to right: what will
happen (destination, options in a word or two), then secondary buttons, then the
main button. While a job runs it shows the current file, speed and time left,
with *Pause* and *Cancel*. Afterwards it says what happened, with *Show in
folder*, until the next action.

## Start

Left: the house, 45 % of the width. It is the drop target; while files are
dragged over the window, its door lights up and the text next to it says what
will happen: "Open photos.zip" or "Compress 12 files". Right: one sentence, the
buttons *Open archive* and *Compress files*, and the recently opened archives.
Recent archives that no longer exist are greyed out.

Dropping one archive opens it, dropping anything else starts a new archive.
Several archives at once are rarely meant to be looked at, so a panel asks:
"12 archives" with *Extract all* (main button, each to where its files belong),
*Convert all*, and *Open each in a window* for up to eight. With archives and other
files at once it asks whether to open the archives or to compress everything.

## Archive

Header: home button, name of the archive (tooltip: path), search field, *Add*,
and a menu with the remaining actions: test, convert, repair, password, comment,
encoding of file names, information, checksums, folders, settings, delete archive.

**Strip.** A patch per kind, width proportional to size, 2 px seams. A patch
shows its share if the text fits. The legend names the kinds in the same order.
Selecting a patch or legend item filters: the list then shows all files of that
kind in the whole archive, selecting it again or Escape removes the filter.
Patches narrower than 4 px are drawn 4 px wide.

**Search.** Use the sliders next to the search box to combine a name pattern,
folder or kind with an inclusive range of local modification dates, sizes or a
case-insensitive text match. File content search skips unreadable and binary entries
and files over 16 MiB. The result includes a skipped count. *Show more* continues
from the next entry.

**Archive tools.** In the overflow menu, *Extract to a fresh folder* keeps the
source, renames the output folder on collisions and leaves the result closed.
*Scan for viruses* sends the single archive on disk to Microsoft Defender on Windows
or a locally installed ClamAV on macOS and Linux. It never passes an archive password
to the scanner. A clean result cannot rule out threats in encrypted or skipped
entries. For local ISO images, *Mount ISO read-only* opens the operating system's
mount tool after confirmation. On Linux this requires UDisks.

**Path.** Breadcrumb from the archive's name to the current folder; every part is
clickable and a drop target for adding files.

**List.** Columns: name (with patch and link target), size, compressed size,
modified, kind; optional: method, checksum. Click on a header sorts, folders stay
on top. Rows are 32 px high and virtualised: a folder with 200 000 files scrolls
smoothly. Selection works as in a file manager: click, Ctrl/⌘ click, Shift click,
arrow keys, Shift+arrows, Ctrl+A, typing letters jumps to a name. Enter opens a
folder or file, Backspace goes up, Delete removes, F2 renames in place. Dragging
rows out of the window extracts them there. Finder asks for regular files at
drop time. Explorer can receive file streams up to 16 MiB each and 32 MiB in total
when the archive has no download mark. Other selections, including folders and
duplicate names, use a private staging folder. Right click opens the actions menu.

**Folders.** A tree of all folders can be shown at the left (F8, remembered). It is
off at first, since the breadcrumb and the list are enough for most archives. The
arrow keys move through it and unfold it; the list follows as soon as they rest, and
Enter goes on in the list. Its folders take what is dropped on them.

**Pictures.** A folder with pictures can be shown as a grid of thumbnails instead of
a list; the switch is next to the path and only there if the folder has any. It is
never switched on by itself. Ctrl+wheel and Ctrl+plus/minus change the size, which is
remembered; Ctrl+0 brings back the usual one. Thumbnails are made while scrolling, for
what is visible, and only from formats the web view can show. Everything else is a
piece of cloth as large as a photo, in a light shade of the colour of its kind, so
that the grid has no holes. Selection and keys are the same as in the list.

**Opening.** Enter on a file unpacks it to a private folder and opens it with its
program; if it is changed there, a line above the list offers to put it back into the
archive. An archive inside the archive opens in a window of its own, whose path
begins with the outer archive; it can be looked at and extracted, not changed.
Programs and scripts are not simply started. A panel says what the file is, shows the
real end of its name, and offers *Extract everything* (main button, because most
programs need the files next to them) and *Run anyway*,
which the system confirms in a dialog of its own: no page can start a program.

**Clipboard.** Ctrl+C puts the selected files on the clipboard, ready to be pasted in
the file manager; Ctrl+V adds files copied there. If none were copied, the doorstep
says so for a moment. *Copy names* in the menu copies the paths as text.

**Password.** *Set password* in the menu, or *Change password* if there is one, opens a
panel that sets, changes or removes it for the whole archive, which means that
everything is encrypted again. If the present one is not known yet, it is asked for
first.

Names that look broken are recognised by the encoding: if it was guessed, a line
above the list says "File names were read as Korean (CP949)" with *Change*. The
panel shows the first names in each plausible encoding; clicking one applies it.

**Preview.** The pane at the right shows images, text, audio and video of the
selected file, and size, dates, method and checksum below. PDF, Office Open XML,
OpenDocument and HWPX previews display text only. Macros never run. Scanned pages
and custom font encodings may yield no text. A notice marks text clipped at 512 KiB.

Finder Quick Look lists up to 200 entries of a local archive of at most 128 MiB.
The sandboxed helper receives only an open file. Explorer's preview pane lists up
to 200 entries from archives of at most 16 MiB and 4096 entries.

**Doorstep.** Destination (menu: next to the archive, Downloads, Desktop, other
folder, recently used), whether a new folder is created, and the main button:
*Extract all* or *Extract 3 files*.

Archives with encrypted names show the password panel instead of the list.

## New archive

The strip shows what will be compressed. Below it are two columns: at the left the
files (name, size, folder) with *Add files*, *Add folder* and *Remove*, at the right
the choices. Below 760 px the files are above the choices, and both scroll together.

* **Format** as tiles, each with a few plain words: ZIP "Opens everywhere", 7z
  "Smallest", EGG and ALZ "For ALZip", TAR.GZ "For Linux", and a menu with the others.
* **Compression**: store, fast, normal, smallest.
* **Password**: off, or a field with *Show*, a strength hint, and *Hide file names*
  where the format can do it.
* **Split**: no, 10 MB, 25 MB (e-mail), 100 MB, 700 MB, 4 GB (FAT32), other size.
* **More options** unfolds method, solid block, settings of the format (such as the
  size of the dictionary, with a sentence each), comment, files to leave out, test
  afterwards, and delete the originals. While it is folded, a line next to it says what
  is different from usual in there.
* **One archive per file** is offered if there are several files or folders.
* **Self-extracting program** (ZIP, 7z, EGG and ALZ) unfolds title, message, folder to extract
  to and a program to run afterwards, and says that virus scanners are suspicious of
  such files.

Choices a format does not support disappear, and what was chosen is kept in case
the user returns to a format that has them.

**Presets** are a row of names above the choices: *As usual* (what the settings say),
*Fast*, *Smallest*, *E-mail* (ZIP in parts of 25 MB) and those of the user. Clicking
one fills in the choices; *Save as preset* appears when they differ from all of them. A
preset can be shown in the right-click menu.

Doorstep: name and folder of the new archive, both editable, and *Compress*.
If the archive exists: "photos.zip already exists" with *Replace* and *Keep both*.
Afterwards the view stays; whoever changes a choice begins another archive with the
same files.

## Convert

The view of a new archive with archives instead of files: what they are, where the
results go, and the same choices. The password of the original is kept unless another
one is chosen. "Convert 3 archives to 7z".

## Checksums

For files from the right-click menu, dropped files, or entries of an archive. One row
per file with its SHA-256; other algorithms can be switched on. A click copies a
value. A field takes a value to compare with and marks the file it belongs to, or
says that none matches; which algorithm it is follows from its length. A checksum file
(`SHA256SUMS`, `*.md5`, `*.sfv`) is recognised and every file in it is verified, with
whatever is wrong at the top.

## Job queue

Open *Job queue* from the start screen, choose the operation and destination, then
add files. Reorder pending items before starting. The queue processes one source at
a time and estimates the remaining duration from completed jobs. Retry skips
successful jobs and selects just the failed entries when their names and destination
are known. History stays in the window, holds up to 100 results and excludes passwords.

Sleep and shutdown require selection, an uninterrupted successful queue, a countdown
and confirmation in a system dialog. Cancel the countdown to leave the computer on.

## While working

A progress bar replaces the strip. Below it are the file count, amount of data
and percentage. A moving marker means the total is unknown. It stops when paused
or when reduced motion is enabled. The current file retains its coloured square.
Only successful jobs reach 100%.

**Conflict panel.** "report.docx already exists here." Both files side by side with
size and date, the newer date marked in words. *Keep both* (main button),
*Replace*, *Skip*, and "Do the same for all other files".

**Password panel.** Name of the archive, one field with *Show*, "Remember this
password", *Unlock*. A wrong password keeps the text and says so. If several archives
are processed, *Skip this archive* goes on with the others.

**Result.** "Extracted 24 files to Downloads". If something failed: "21 files
extracted, 3 are damaged" with a list of the names and reasons, and what can be
done about it.

The computer does not go to sleep while a job is running. Closing the window during
a job asks in a panel whether to stop it: *Stop and close*, or *Continue*. If files were
changed in other programs and the archive does not have the changes yet, it asks whether
to save them: *Save in the archive*, or *Close*. This is the same for Ctrl+W.

## Task window

Jobs from the right-click menu run in a small window (480 × 196). File count,
data size and percentage appear below the progress bar. Time left and speed
have their own line. The window grows to fit wrapped text and questions.
The bottom bar shows the current file and controls. The title is the name of the archive, with
"(1 of 3)" if there are several. It never takes the focus. It closes by itself after
success unless the pointer is inside, at once after *Cancel*, and stays open with an
explanation after a failure.

## Setup

Six questions, one per screen, answered with one click or Enter; *Back* always
works and nothing is changed before the last step. On the left the house is
coloured in, one part per answer. Pale stitches mark the parts still to come. On the
right the question, always at the same height, a sentence why it is asked, and the
answers as large rows with the recommended one selected. A language is tried out as
soon as it is chosen. The questions come when Baby Deer is started by itself; whoever opens
an archive sees the archive.

| # | Question | Answers | Part of the house |
|---|----------|---------|-------------------|
| 1 | Which language do you want to use? | detected language first, then all others | ground |
| 2 | Which files should open with Baby Deer? | all archives, the common ones, let me choose, none for now | walls |
| 3 | What should a double click do? | show what is inside, extract right away | door |
| 4 | Do you want Baby Deer in the right-click menu? | yes, no; a small picture of the menu | windows |
| 5 | How do you usually want to compress? | ZIP: opens everywhere; 7z: smallest; EGG: for ALZip | roof |
| 6 | Do you also use a terminal or an AI assistant? | set up the `babydeer` command, no | chimney |

The fourth question is left out if no file manager of the computer can have more entries
in its menu, which happens on Linux.

Then a summary of the answers, each of which leads back to its question, with *Set up
Baby Deer*, the result of each step, and on systems that insist on it, a button to the
system's settings with one sentence what to do there. The door lights up. A button leads
to the text that tells AI assistants about the command. *Skip setup* is available on
every screen and leaves everything as it is; setup can be repeated from the settings.

## Settings

List of pages at the left, page at the right; changes apply at once, there is no
OK button. A search field finds any setting by its words, also by words that are not in
its name. If something on a page is not as it was after the installation, the page can
be reset on its own, and that can be undone.

| Page | Settings |
|---|---|
| General | language, light or dark, remember opened archives, low priority while working, number of threads, save all settings to a file and load them, repeat the setup |
| File types | the types in groups with the program that opens each now; what a double click does |
| Right-click menu | on or off, which items in which order, presets as items, a live picture of the menu |
| Extracting | destination, new folder, existing files, open the folder afterwards, move the archive to the trash, system files and patterns to leave out, encoding of old names, maximum entries and unpacked MiB |
| Compressing | format, compression, method, split, folder for new archives, system files and patterns to leave out, links, test afterwards, presets, optional date or date and time in suggested names |
| Passwords | saved passwords: add, rename, remove; try them automatically |
| Command line and AI | the `babydeer` command in every terminal, and a text to copy that tells AI assistants to use it |
| About | version, licences, website, manual or opt-in GitHub update checks |

### Right-click menu

New menus offer *Extract here* and *Smart extract*. Both extract beside the archive.
*Extract here* keeps the archive's folder structure without adding a folder.
*Smart extract* adds a folder named after the archive when there are several top-level
items. To always add that folder, enable *Extract to ‘Holiday’* in the menu settings.

Enable *Extract to…* to choose a folder immediately. Windows 11's top-level
Explorer menu requires a signed installation with a trusted package identity.
The classic menu is available through *Show more options*.

## Keyboard

| Action | Keys |
|---|---|
| Open archive / new archive | Ctrl+O / Ctrl+N |
| Extract | Ctrl+E |
| Search | Ctrl+F |
| Add files | Insert, Ctrl+Shift+A |
| Delete, rename | Delete, F2 |
| Test | Ctrl+T |
| Preview pane, folders | F7, F8 |
| Size of thumbnails | Ctrl+plus, Ctrl+minus, Ctrl+0 |
| Copy files, add copied files | Ctrl+C, Ctrl+V |
| Parent folder | Backspace, Alt+↑ |
| Settings | Ctrl+, |
| New window / close window | Ctrl+Shift+N / Ctrl+W |

⌘ replaces Ctrl on macOS.

## Words

Plain and short. Buttons name the result: *Extract 3 files*, not *OK*. The words
stay the same through a flow: *Compress* leads to "Compressed 24 files". Errors
say what happened, to which file, and what to do next; the technical message is
one click away with *Copy details*. No exclamation marks, no "please", no
apologies.
